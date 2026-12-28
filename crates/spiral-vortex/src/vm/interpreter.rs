//! Tree-walking interpreter for the Vortex JavaScript engine.
//!
//! Environments are shared `Rc` records, so closures capture
//! bindings by reference: a closure created in a scope observes
//! later assignments to variables in that scope, including other
//! closures created there. Objects are likewise shared handles
//! (see `value::object`), which is what makes prototype chains,
//! `this` mutation, Proxy targets and Promise state coherent.
//!
//! Exceptions travel as [`FlowError`]: engine errors, user
//! `throw` values, and async suspension signals are distinct so
//! `try/catch` binds the actual thrown JsValue while `await`
//! suspension unwinds to the async driver without being caught.
//! Statement control flow (`return`/`break`/`continue`) travels
//! as [`Flow`] values.

use crate::ast::expr::{
    ArrowBody, AssignOp, BinaryOp, BindingPattern, ClassField, ExprKind, LogicalOp, MemberOp,
    Param, PropertyKey, PropertyKind, UnaryOp, UpdateOp,
};
use crate::ast::stmt::{ForInit, StmtKind};
use crate::ast::{Expr, Program, Stmt};
use crate::builtins;
use crate::error::{VortexError, VortexResult};
use crate::value::jsvalue::SymbolData;
use crate::value::number::{to_int32, to_uint32};
use crate::value::object::{
    CallableData, JsObject, PromiseReaction, PropDesc, PropKey, ResolvedField, UserBody,
    UserFunction,
};
use crate::value::JsValue;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// One binding in an environment record.
#[derive(Debug, Clone)]
struct Binding {
    value: JsValue,
    mutable: bool,
}

#[derive(Debug, Clone)]
struct EnvInner {
    bindings: HashMap<String, Binding>,
    parent: Option<Environment>,
    var_scope: bool,
}

/// A variable environment (one scope), shared by reference.
#[derive(Debug, Clone)]
pub struct Environment {
    inner: Rc<RefCell<EnvInner>>,
}

/// Outcome of an assignment to a named binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AssignOutcome {
    Assigned,
    NotFound,
    Immutable,
}

impl Environment {
    pub fn new(parent: Option<Environment>) -> Self {
        Self::from_parts(parent, true)
    }

    fn from_parts(parent: Option<Environment>, var_scope: bool) -> Self {
        Self {
            inner: Rc::new(RefCell::new(EnvInner {
                bindings: HashMap::new(),
                parent,
                var_scope,
            })),
        }
    }

    /// A child scope; `var_scope` marks function/global scopes
    /// that own `var` bindings.
    pub(crate) fn child(&self, var_scope: bool) -> Self {
        Self::from_parts(Some(self.clone()), var_scope)
    }

    /// Whether both handles name the same environment record.
    fn parent(&self) -> Option<Environment> {
        self.inner.borrow().parent.clone()
    }

    /// Whether both handles denote the same record.
    pub(crate) fn same(&self, other: &Environment) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }

    /// The outermost (global) environment in this chain.
    pub fn global(&self) -> Environment {
        match self.parent() {
            Some(parent) => parent.global(),
            None => self.clone(),
        }
    }

    /// Define a mutable binding in this scope.
    pub fn define(&self, name: &str, value: JsValue) {
        self.define_binding(name, value, true);
    }

    pub(crate) fn define_binding(&self, name: &str, value: JsValue, mutable: bool) {
        self.inner
            .borrow_mut()
            .bindings
            .insert(name.to_string(), Binding { value, mutable });
    }

    /// Define a binding in the nearest enclosing var scope.
    pub(crate) fn define_var(&self, name: &str, value: JsValue) {
        if self.inner.borrow().var_scope {
            self.define_binding(name, value, true);
            return;
        }
        match self.parent() {
            Some(parent) => parent.define_var(name, value),
            None => self.define_binding(name, value, true),
        }
    }

    /// The nearest enclosing var-scope environment.
    pub(crate) fn var_scope_env(&self) -> Environment {
        if self.inner.borrow().var_scope {
            return self.clone();
        }
        match self.parent() {
            Some(parent) => parent.var_scope_env(),
            None => self.clone(),
        }
    }

    pub(crate) fn has_own_local(&self, name: &str) -> bool {
        self.inner.borrow().bindings.contains_key(name)
    }

    /// Value of this scope's own binding, without walking parents.
    pub(crate) fn get_own_local(&self, name: &str) -> Option<JsValue> {
        self.inner
            .borrow()
            .bindings
            .get(name)
            .map(|b| b.value.clone())
    }

    /// Look up a binding by name, walking the scope chain.
    pub fn get(&self, name: &str) -> Option<JsValue> {
        let found = {
            let inner = self.inner.borrow();
            inner.bindings.get(name).map(|b| b.value.clone())
        };
        match found {
            Some(value) => Some(value),
            None => self.parent().and_then(|p| p.get(name)),
        }
    }

    /// Assign to an existing binding, walking the scope chain.
    /// Immutable (`const`) bindings report `Immutable`.
    pub(crate) fn assign(&self, name: &str, value: JsValue) -> AssignOutcome {
        let mut inner = self.inner.borrow_mut();
        if let Some(binding) = inner.bindings.get_mut(name) {
            if !binding.mutable {
                return AssignOutcome::Immutable;
            }
            binding.value = value;
            return AssignOutcome::Assigned;
        }
        drop(inner);
        match self.parent() {
            Some(parent) => parent.assign(name, value),
            None => AssignOutcome::NotFound,
        }
    }

    /// Set an existing binding. Returns false if the binding was
    /// not found or is immutable.
    pub fn set(&self, name: &str, value: JsValue) -> bool {
        self.assign(name, value) == AssignOutcome::Assigned
    }
}

/// Which engine executes a script/function unit (M2-06).
/// `Auto` compiles to bytecode when the compiler accepts the
/// unit and falls back to the tree-walker otherwise;
/// `TreeOnly` forces the tree-walker (differential testing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExecMode {
    /// Bytecode VM with tree-walker fallback per unit.
    #[default]
    Auto,
    /// Always the tree-walking interpreter.
    TreeOnly,
}

/// Statement flow other than exceptions.
#[derive(Debug, Clone)]
pub(crate) enum Flow {
    Normal(JsValue),
    Return(JsValue),
    Break(Option<String>),
    Continue(Option<String>),
}

impl Flow {
    fn value(&self) -> JsValue {
        match self {
            Flow::Normal(value) | Flow::Return(value) => value.clone(),
            _ => JsValue::Undefined,
        }
    }

    fn is_normal(&self) -> bool {
        matches!(self, Flow::Normal(_))
    }
}

/// The result of evaluating a statement (retained public surface).
#[derive(Debug)]
pub enum Completion {
    /// Normal completion — continue to next statement.
    Normal,
    /// `return value` — propagate upward to the function caller.
    Return(JsValue),
    /// `break label` — propagate upward to the nearest loop/switch.
    Break(Option<String>),
    /// `continue label` — propagate upward to the nearest loop.
    Continue(Option<String>),
}

/// Errors and suspension signals that unwind evaluation.
#[derive(Debug)]
pub(crate) enum FlowError {
    Engine(VortexError),
    Throw(JsValue),
    Suspend { index: usize, awaited: JsValue },
}

impl From<VortexError> for FlowError {
    fn from(error: VortexError) -> Self {
        FlowError::Engine(error)
    }
}

pub(crate) type FlowResult<T> = Result<T, FlowError>;

fn type_error(message: impl Into<String>) -> FlowError {
    FlowError::Engine(VortexError::TypeError(message.into()))
}

/// Crate-visible alias used by the stack VM.
pub(crate) fn type_error_pub(message: String) -> FlowError {
    type_error(message)
}

/// SyntaxError counterpart of [`type_error_pub`] for crate
/// modules outside this one (the live DOM bindings, M3-24).
pub(crate) fn syntax_error_pub(message: String) -> FlowError {
    syntax_error(message)
}

fn reference_error(message: impl Into<String>) -> FlowError {
    FlowError::Engine(VortexError::ReferenceError(message.into()))
}

fn syntax_error(message: impl Into<String>) -> FlowError {
    FlowError::Engine(VortexError::SyntaxError(message.into()))
}

/// A native (Rust-implemented) function. The boolean is `true`
/// when invoked through `new`.
pub(crate) type NativeFn =
    Rc<dyn Fn(&mut Interpreter, JsValue, Vec<JsValue>, bool) -> FlowResult<JsValue>>;

/// Per-statement `await` bookkeeping for one async execution
/// segment. `memo` holds already-resolved await values by
/// occurrence index within the statement being executed;
/// `throw_at` replays a rejection at its occurrence.
#[derive(Debug, Default)]
struct AwaitCtx {
    next: usize,
    memo: Vec<Option<JsValue>>,
    throw_at: Option<(usize, JsValue)>,
}

/// State of one suspended async function invocation. Kept in an
/// `Rc` so promise reactions and microtask jobs can resume it.
#[derive(Debug)]
pub(crate) struct AsyncState {
    pub func: UserFunction,
    pub this_value: JsValue,
    pub resolve: JsValue,
    pub reject: JsValue,
    pub env: Environment,
    pub stmt_index: usize,
    pub memo: Vec<Option<JsValue>>,
    pub throw_at: Option<(usize, JsValue)>,
    pub pending: Option<(usize, Result<JsValue, JsValue>)>,
    /// Occurrence index of the await this invocation is parked
    /// on, recorded when a reaction is attached so the settling
    /// promise can store the outcome at the right slot.
    pub await_index: usize,
    pub started: bool,
}

/// One scheduled timer: `setTimeout`/`setInterval` state
/// owned by the interpreter and fired by `pump_events`.
/// Brought across from PR #110 (M3-03) for page scripts
/// (M3-24); the worker host that first used it stays with
/// M3-03.
#[derive(Debug)]
pub(crate) struct ScheduledTimer {
    pub id: u64,
    pub deadline: Instant,
    pub callback: JsValue,
    pub args: Vec<JsValue>,
    /// `Some(period_ms)` for intervals; `None` for one-shots.
    pub interval_ms: Option<u64>,
}

/// One queued microtask.
#[derive(Debug)]
pub(crate) enum Job {
    Call {
        func: JsValue,
        this: JsValue,
        args: Vec<JsValue>,
    },
    PromiseReaction {
        reaction: PromiseReaction,
        fulfilled: bool,
        value: JsValue,
    },
    AsyncResume(Rc<RefCell<AsyncState>>),
}

/// Per-call frame data: the home object and superclass available
/// to `super` in the innermost executing method/constructor.
#[derive(Debug, Clone, Default)]
struct EvalFrame {
    home_object: Option<JsValue>,
    super_class: Option<JsValue>,
    super_called: bool,
    /// The `this` value `super(...)` rebound to, when it
    /// differs from the preallocated instance (for example
    /// `ArrayCreate` on a subclass instance). A derived
    /// constructor that returns no object yields this.
    bound_this: Option<JsValue>,
    class_fields: Vec<ResolvedField>,
    class_env: Option<Environment>,
    fields_initialized: bool,
}

/// Saved execution state swapped around nested calls.
struct ExecSnapshot {
    env: Environment,
    this: JsValue,
    await_ctx: Option<Rc<RefCell<AwaitCtx>>>,
}

/// The tree-walking interpreter.
pub struct Interpreter {
    /// The current environment.
    pub env: Environment,
    /// The value of `this` in the current context.
    pub this: JsValue,
    /// Console output buffer (used by `console.log`, etc.).
    pub console_out: Vec<String>,
    global_env: Environment,
    global_object: JsValue,
    object_prototype: JsValue,
    function_prototype: JsValue,
    native_fns: Vec<NativeFn>,
    microtasks: VecDeque<Job>,
    /// Scheduled timers, fired by `pump_events` (M3-24,
    /// from PR #110).
    timers: Vec<ScheduledTimer>,
    next_timer_id: u64,
    /// Interval ids cleared while firing (a callback clearing
    /// its own interval must not resurrect on reinsert).
    cancelled_timer_ids: HashSet<u64>,
    /// Host deadline for timer pumping (review round 1):
    /// `pump_events` stops between firings once past it, so
    /// a self-rescheduling timer cannot hold `run()` far
    /// beyond the host's budget. `None` means unbounded
    /// (the pre-host behaviour for embedders/tests).
    pump_deadline: Option<Instant>,
    /// Execution deadline for runaway script loops (M3-45).
    exec_deadline: Option<Instant>,
    exec_step_count: u64,
    /// CSP `'unsafe-eval'` verdict for this realm (M3-24):
    /// when false, the `Function` constructor refuses to
    /// build code. Hosts running untrusted pages set it from
    /// the document's CSP; the default allows (no policy).
    eval_allowed: bool,
    frames: Vec<EvalFrame>,
    await_ctx: Option<Rc<RefCell<AwaitCtx>>>,
    call_depth: usize,
    /// Bytecode VM vs tree-walker selection (M2-06).
    exec_mode: ExecMode,
    /// Next Symbol identity to mint in this realm.
    next_symbol_id: u64,
    /// The `Symbol.for` global registry, key → symbol value.
    symbol_registry: HashMap<String, JsValue>,
    /// Well-known symbols by intrinsic name (`"iterator"`, …),
    /// populated by `builtins::symbol::install`.
    well_known_symbols: Vec<(&'static str, JsValue)>,
    /// Evaluated ES module namespace objects keyed by canonical URL (M3-45).
    modules: HashMap<String, JsObject>,
}

const MAX_CALL_DEPTH: usize = 512;
const MAX_MICROTASKS_PER_DRAIN: usize = 100_000;

impl Default for Interpreter {
    fn default() -> Self {
        Self::new()
    }
}

impl Interpreter {
    /// Create a new interpreter with the global environment and
    /// all builtins registered.
    pub fn new() -> Self {
        let global_env = Environment::new(None);
        let object_prototype = JsValue::Object(JsObject::null_prototype("Object"));
        let global_object_obj = JsObject::new("globalThis");
        let global_object = JsValue::Object(global_object_obj.clone());
        global_object_obj.set_prototype_value(Some(object_prototype.clone()));
        let mut interp = Self {
            env: global_env.clone(),
            this: global_object.clone(),
            console_out: Vec::new(),
            global_env,
            global_object,
            object_prototype,
            function_prototype: JsValue::Undefined,
            native_fns: Vec::new(),
            microtasks: VecDeque::new(),
            timers: Vec::new(),
            next_timer_id: 1,
            cancelled_timer_ids: HashSet::new(),
            pump_deadline: None,
            exec_deadline: None,
            exec_step_count: 0,
            eval_allowed: true,
            frames: Vec::new(),
            await_ctx: None,
            call_depth: 0,
            exec_mode: ExecMode::Auto,
            next_symbol_id: 1,
            symbol_registry: HashMap::new(),
            well_known_symbols: Vec::new(),
            modules: HashMap::new(),
        };
        interp.install_globals();
        interp
    }

    fn install_globals(&mut self) {
        // `Function.prototype` is itself a callable empty function;
        // create it first so every native links to it.
        let function_prototype = self.make_native("", 0, |_interp, _this, _args, _is_new| {
            Ok(JsValue::Undefined)
        });
        if let Some(obj) = function_prototype.as_object() {
            obj.set_prototype_value(Some(self.object_prototype.clone()));
        }
        self.function_prototype = function_prototype.clone();
        self.install_function_prototype_props();

        // Symbol first: other builtins look well-known symbols
        // up at install time (e.g. `Array[Symbol.species]`).
        builtins::symbol::install(self);
        builtins::error::install(self);
        builtins::object::install(self);
        builtins::array::install(self);
        builtins::wrappers::install(self);
        builtins::math::install(self);
        builtins::console::install(self);
        builtins::promise::install(self);
        builtins::proxy::install(self);
        builtins::reflect::install(self);
        builtins::structured_clone::install(self);
        builtins::json::install(self);
        builtins::encoding::install(self);
        self.define_global(
            "navigator",
            JsValue::Object(builtins::navigator::create_navigator_object(
                builtins::navigator::DEFAULT_LANGUAGES,
            )),
        );

        // The `Function` constructor builds a function by parsing
        // the supplied parameter list and body source.
        let function_ctor = self.make_native("Function", 1, |interp, _this, args, _is_new| {
            interp.construct_function_ctor(args)
        });
        if let Some(obj) = function_ctor.as_object() {
            obj.set_prototype_value(Some(self.object_prototype.clone()));
            obj.define_descriptor(
                "prototype",
                PropDesc::data_attrs(function_prototype.clone(), true, false, false),
            );
        }
        self.define_global("Function", function_ctor);

        self.define_global("globalThis", self.global_object.clone());
        self.define_global("undefined", JsValue::Undefined);
        self.define_global("NaN", JsValue::Number(f64::NAN));
        self.define_global("Infinity", JsValue::Number(f64::INFINITY));

        let parse_int = self.make_native("parseInt", 2, |interp, _this, args, _is_new| {
            builtins::wrappers::parse_int_value(interp, &args)
        });
        self.define_global("parseInt", parse_int);
        let parse_float = self.make_native("parseFloat", 1, |interp, _this, args, _is_new| {
            builtins::wrappers::parse_float_value(interp, &args)
        });
        self.define_global("parseFloat", parse_float);
        let is_nan = self.make_native("isNaN", 1, |interp, _this, args, _is_new| {
            let n = interp.to_number_value(&first_arg(&args))?;
            Ok(JsValue::Bool(n.is_nan()))
        });
        self.define_global("isNaN", is_nan);
        let is_finite = self.make_native("isFinite", 1, |interp, _this, args, _is_new| {
            let n = interp.to_number_value(&first_arg(&args))?;
            Ok(JsValue::Bool(n.is_finite()))
        });
        self.define_global("isFinite", is_finite);
        let queue_microtask =
            self.make_native("queueMicrotask", 1, |interp, _this, args, _is_new| {
                let cb = first_arg(&args);
                if !interp.is_callable(&cb) {
                    return Err(type_error("queueMicrotask callback is not a function"));
                }
                interp.enqueue_job(Job::Call {
                    func: cb,
                    this: JsValue::Undefined,
                    args: Vec::new(),
                });
                Ok(JsValue::Undefined)
            });
        self.define_global("queueMicrotask", queue_microtask);
        self.install_timers();
    }

    /// Register `setTimeout`/`setInterval`/`clearTimeout`/
    /// `clearInterval` — brought across from PR #110 (M3-03)
    /// for page scripts (M3-24). Previously the whole timer
    /// surface was absent and the `event_loop` module's
    /// queues were unwired stubs.
    ///
    /// Subset, documented: callbacks must be functions
    /// (string callbacks are a TypeError, not an eval);
    /// timer ids are numbers; negative/NaN delays clamp to 0
    /// and intervals clamp to a 1ms minimum period.
    fn install_timers(&mut self) {
        let set_timeout = self.make_native("setTimeout", 2, |interp, _this, args, _is_new| {
            interp.schedule_timer(&args, None)
        });
        self.define_global("setTimeout", set_timeout);
        let set_interval = self.make_native("setInterval", 2, |interp, _this, args, _is_new| {
            interp.schedule_timer(&args, Some(()))
        });
        self.define_global("setInterval", set_interval);
        let clear_timeout = self.make_native("clearTimeout", 1, |interp, _this, args, _is_new| {
            interp.clear_timer(&args);
            Ok(JsValue::Undefined)
        });
        self.define_global("clearTimeout", clear_timeout);
        let clear_interval =
            self.make_native("clearInterval", 1, |interp, _this, args, _is_new| {
                interp.clear_timer(&args);
                Ok(JsValue::Undefined)
            });
        self.define_global("clearInterval", clear_interval);
    }

    /// Mint a fresh Symbol value with the given description.
    pub(crate) fn mint_symbol(&mut self, description: Option<String>) -> JsValue {
        let id = self.next_symbol_id;
        self.next_symbol_id = self.next_symbol_id.wrapping_add(1).max(1);
        JsValue::Symbol(SymbolData::new(id, description, None))
    }

    /// `Symbol.for(key)`: the registry symbol for `key`, minted
    /// on first use (its description is the key).
    pub(crate) fn symbol_for(&mut self, key: &str) -> JsValue {
        if let Some(existing) = self.symbol_registry.get(key) {
            return existing.clone();
        }
        let id = self.next_symbol_id;
        self.next_symbol_id = self.next_symbol_id.wrapping_add(1).max(1);
        let value = JsValue::Symbol(SymbolData::new(
            id,
            Some(key.to_string()),
            Some(key.to_string()),
        ));
        self.symbol_registry.insert(key.to_string(), value.clone());
        value
    }

    /// Record a well-known symbol under its intrinsic name
    /// (install time, from `builtins::symbol`).
    pub(crate) fn set_well_known_symbol(&mut self, name: &'static str, value: JsValue) {
        self.well_known_symbols.push((name, value));
    }

    /// The well-known symbol value for `name`, if installed.
    pub(crate) fn well_known_symbol(&self, name: &str) -> Option<JsValue> {
        self.well_known_symbols
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.clone())
    }

    /// The well-known symbol for `name` as a property key.
    pub(crate) fn well_known_key(&self, name: &str) -> Option<PropKey> {
        match self.well_known_symbol(name) {
            Some(JsValue::Symbol(data)) => Some(PropKey::Sym(data)),
            _ => None,
        }
    }

    fn schedule_timer(&mut self, args: &[JsValue], interval: Option<()>) -> FlowResult<JsValue> {
        let callback = first_arg(args);
        if !self.is_callable(&callback) {
            return Err(type_error(
                "timer callback is not a function (string callbacks are not supported)",
            ));
        }
        let delay_number = match args.get(1) {
            Some(value) => self.to_number_value(value)?,
            None => 0.0,
        };
        let delay_ms = if delay_number.is_nan() || delay_number < 0.0 {
            0
        } else {
            delay_number as u64
        };
        let delay_ms = match interval {
            Some(()) => delay_ms.max(1),
            None => delay_ms,
        };
        let id = self.next_timer_id;
        self.next_timer_id = self.next_timer_id.wrapping_add(1).max(1);
        self.timers.push(ScheduledTimer {
            id,
            deadline: Instant::now() + Duration::from_millis(delay_ms),
            callback,
            args: args.iter().skip(2).cloned().collect(),
            interval_ms: interval.map(|()| delay_ms),
        });
        Ok(JsValue::Number(id as f64))
    }

    fn clear_timer(&mut self, args: &[JsValue]) {
        let id = self.to_number_value(&first_arg(args)).unwrap_or(f64::NAN) as u64;
        self.timers.retain(|timer| timer.id != id);
        // Record even when nothing was removed: an interval
        // cleared from inside its own callback is reinserted
        // by the pump afterwards and must stay cancelled.
        self.cancelled_timer_ids.insert(id);
    }

    /// Time until the earliest timer deadline, if any.
    pub(crate) fn next_timer_in(&self) -> Option<Duration> {
        let now = Instant::now();
        self.timers
            .iter()
            .map(|timer| timer.deadline)
            .min()
            .map(|earliest| earliest.saturating_duration_since(now))
    }

    /// Fire every due timer (each followed by a microtask
    /// drain, per macrotask semantics), looping until no
    /// timer is due. Returns how many timer callbacks ran.
    /// Distant timers stay scheduled; a per-pump firing cap
    /// bounds pathological 0ms-chains and intervals.
    pub fn pump_events(&mut self) -> VortexResult<usize> {
        const MAX_TIMER_FIRINGS_PER_PUMP: usize = 10_000;
        if self.timers.is_empty() {
            // Nothing can resurrect intervals into an empty
            // set, so recorded cancellations are dead weight.
            self.cancelled_timer_ids.clear();
        }
        let mut fired = 0usize;
        // A throwing callback is recorded and pumping
        // continues with the remaining due timers (review
        // round 1); the first failure surfaces at the end.
        let mut first_error: Option<VortexError> = None;
        loop {
            if let Err(error) = self.drain_microtasks() {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
            if let Some(deadline) = self.pump_deadline {
                if Instant::now() >= deadline {
                    break;
                }
            }
            let now = Instant::now();
            let due_index = self
                .timers
                .iter()
                .enumerate()
                .filter(|(_, timer)| timer.deadline <= now)
                .min_by_key(|(_, timer)| timer.deadline)
                .map(|(index, _)| index);
            let Some(index) = due_index else {
                break;
            };
            let timer = self.timers.remove(index);
            self.enqueue_job(Job::Call {
                func: timer.callback.clone(),
                this: JsValue::Undefined,
                args: timer.args.clone(),
            });
            fired += 1;
            // Microtasks drain at the top of the next loop
            // iteration, i.e. after this timer task — the
            // macrotask boundary.
            if let Some(period_ms) = timer.interval_ms {
                if !self.cancelled_timer_ids.contains(&timer.id) {
                    // Advance from the fired deadline, not from
                    // now: periods that elapsed while the host
                    // was busy are due immediately (catch-up,
                    // still bounded by the per-pump firing cap).
                    let next_deadline = timer.deadline + Duration::from_millis(period_ms);
                    self.timers.push(ScheduledTimer {
                        deadline: next_deadline,
                        ..timer
                    });
                }
            }
            if fired >= MAX_TIMER_FIRINGS_PER_PUMP {
                break;
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(fired),
        }
    }

    /// Set the CSP `'unsafe-eval'` verdict for this realm
    /// (M3-24). Hosts embedding untrusted pages pass the
    /// document policies' answer; see the `eval_allowed`
    /// field.
    pub(crate) fn set_eval_allowed(&mut self, allowed: bool) {
        self.eval_allowed = allowed;
    }

    /// Set (or clear, with `None`) the host deadline
    /// `pump_events` checks between timer firings (review
    /// round 1). Applies to the pump inside `run()` too, so
    /// no single `execute` can spend unbounded time in
    /// timer callbacks.
    pub(crate) fn set_pump_deadline(&mut self, deadline: Option<Instant>) {
        self.pump_deadline = deadline;
    }

    /// Set (or clear) the execution deadline for runaway script loops.
    pub(crate) fn set_exec_deadline(&mut self, deadline: Option<Instant>) {
        self.exec_deadline = deadline;
        self.exec_step_count = 0;
    }

    /// Check the execution deadline periodically (every 1024 steps).
    #[inline]
    pub(crate) fn check_exec_budget(&mut self) -> FlowResult<()> {
        if let Some(deadline) = self.exec_deadline {
            self.exec_step_count = self.exec_step_count.wrapping_add(1);
            if (self.exec_step_count & 1023) == 0 && Instant::now() >= deadline {
                return Err(FlowError::Engine(VortexError::Internal(
                    "script execution budget exceeded".to_string(),
                )));
            }
        }
        Ok(())
    }

    fn install_function_prototype_props(&mut self) {
        let Some(proto_obj) = self.function_prototype.as_object().cloned() else {
            return;
        };
        let call_fn = self.make_native("call", 1, |interp, this, args, _is_new| {
            if !interp.is_callable(&this) {
                return Err(type_error(
                    "Function.prototype.call called on a non-function",
                ));
            }
            let this_arg = args.first().cloned().unwrap_or(JsValue::Undefined);
            let rest: Vec<JsValue> = args.iter().skip(1).cloned().collect();
            interp.call_value(this, this_arg, rest)
        });
        proto_obj.define_descriptor("call", PropDesc::data_attrs(call_fn, true, false, true));
        let apply_fn = self.make_native("apply", 2, |interp, this, args, _is_new| {
            if !interp.is_callable(&this) {
                return Err(type_error(
                    "Function.prototype.apply called on a non-function",
                ));
            }
            let this_arg = args.first().cloned().unwrap_or(JsValue::Undefined);
            let list = args.get(1).cloned().unwrap_or(JsValue::Undefined);
            let values = interp.argument_list(&list)?;
            interp.call_value(this, this_arg, values)
        });
        proto_obj.define_descriptor("apply", PropDesc::data_attrs(apply_fn, true, false, true));
        let bind_fn = self.make_native("bind", 1, |interp, this, args, _is_new| {
            if !interp.is_callable(&this) {
                return Err(type_error(
                    "Function.prototype.bind called on a non-function",
                ));
            }
            let this_arg = args.first().cloned().unwrap_or(JsValue::Undefined);
            let bound_args: Vec<JsValue> = args.iter().skip(1).cloned().collect();
            Ok(interp.make_bound_function(this, this_arg, bound_args))
        });
        proto_obj.define_descriptor("bind", PropDesc::data_attrs(bind_fn, true, false, true));
        let to_string_fn = self.make_native("toString", 0, |interp, this, _args, _is_new| {
            if !interp.is_callable(&this) {
                return Err(type_error(
                    "Function.prototype.toString called on a non-function",
                ));
            }
            let name = match this.as_object().and_then(|o| o.get_own("name")) {
                Some(JsValue::String(s)) => s,
                _ => String::new(),
            };
            Ok(JsValue::String(format!(
                "function {name}() {{ [native code] }}"
            )))
        });
        proto_obj.define_descriptor(
            "toString",
            PropDesc::data_attrs(to_string_fn, true, false, true),
        );
    }

    fn construct_function_ctor(&mut self, args: Vec<JsValue>) -> FlowResult<JsValue> {
        if !self.eval_allowed {
            return Err(type_error(
                "eval blocked by Content Security Policy: 'unsafe-eval' is required",
            ));
        }
        let (params_text, body_text) = match args.split_last() {
            Some((body, params)) => {
                let body = self.to_js_string(body)?;
                let mut names = Vec::new();
                for param in params {
                    names.push(self.to_js_string(param)?);
                }
                (names.join(","), body)
            }
            None => (String::new(), String::new()),
        };
        let source = format!("(function ({params_text}) {{ {body_text} }})");
        let tokens = crate::lexer::lex(&source);
        let program = crate::parser::parse(&tokens).map_err(FlowError::Engine)?;
        let Some(stmt) = program.body.first() else {
            return Err(syntax_error("Function constructor produced no function"));
        };
        let crate::ast::stmt::StmtKind::Expr(expr) = &stmt.kind else {
            return Err(syntax_error("Function constructor produced no function"));
        };
        let crate::ast::expr::ExprKind::Function { params, body, .. } = &expr.kind else {
            return Err(syntax_error("Function constructor produced no function"));
        };
        let uf = UserFunction {
            name: Some(String::new()),
            params: params.clone(),
            body: UserBody::Block(body.clone()),
            env: self.global_env.clone(),
            is_async: false,
            is_arrow: false,
            captured_this: JsValue::Undefined,
            home_object: None,
            super_class: None,
            self_name: false,
            compiled: None,
        };
        Ok(self.make_function_value(uf, true))
    }

    /// Register a native function and return its JS value.
    pub(crate) fn make_native(
        &mut self,
        name: &str,
        length: usize,
        f: impl Fn(&mut Interpreter, JsValue, Vec<JsValue>, bool) -> FlowResult<JsValue> + 'static,
    ) -> JsValue {
        let index = self.native_fns.len();
        self.native_fns.push(Rc::new(f));
        let obj = JsObject::new("Function");
        obj.set_prototype_value(Some(self.function_prototype.clone()));
        obj.set_callable(CallableData::Native(index));
        obj.set("name", JsValue::String(name.to_string()));
        obj.set("length", JsValue::Number(length as f64));
        JsValue::Function(obj)
    }

    /// Create a bound function value.
    pub(crate) fn make_bound_function(
        &self,
        target: JsValue,
        this_arg: JsValue,
        args: Vec<JsValue>,
    ) -> JsValue {
        let obj = JsObject::new("Function");
        obj.set_prototype_value(Some(self.function_prototype.clone()));
        let target_name = match target.as_object().and_then(|o| o.get_own("name")) {
            Some(JsValue::String(s)) => s,
            _ => String::new(),
        };
        obj.set("name", JsValue::String(format!("bound {target_name}")));
        let target_len = match target.as_object().and_then(|o| o.get_own("length")) {
            Some(JsValue::Number(n)) => (n as usize).saturating_sub(args.len()),
            _ => 0,
        };
        obj.set("length", JsValue::Number(target_len as f64));
        obj.set_callable(CallableData::Bound {
            target,
            this_arg,
            args,
        });
        JsValue::Function(obj)
    }

    /// Create a user function value. `needs_prototype` controls
    /// the automatic `.prototype` object (methods and arrows do
    /// not receive one).
    pub(crate) fn make_function_value(
        &self,
        mut uf: UserFunction,
        needs_prototype: bool,
    ) -> JsValue {
        // Compile once at creation (M2-06): the shared
        // `CompiledFunction` rides along in every clone of this
        // function value, so inline caches/feedback persist
        // across calls without a per-call cache key.
        if uf.compiled.is_none() && !uf.is_async {
            if let UserBody::Block(stmts) = &uf.body {
                let name = uf.name.clone().unwrap_or_default();
                if let Ok(chunk) = crate::vm::compiler::compile_function(&name, &uf.params, stmts) {
                    if chunk.verify().is_ok() {
                        uf.compiled =
                            Some(Rc::new(crate::vm::bytecode::CompiledFunction::new(chunk)));
                    }
                }
            }
        }
        let obj = JsObject::new("Function");
        obj.set_prototype_value(Some(self.function_prototype.clone()));
        let name = uf.name.clone().unwrap_or_default();
        let length = parameter_length(&uf.params);
        obj.set("name", JsValue::String(name));
        obj.set("length", JsValue::Number(length as f64));
        let value = JsValue::Function(obj.clone());
        if uf.self_name {
            if let Some(name) = &uf.name {
                uf.env.define_binding(&name.clone(), value.clone(), false);
            }
        }
        obj.set_callable(CallableData::User(uf));
        if needs_prototype {
            let proto = JsObject::with_prototype("Object", Some(self.object_prototype.clone()));
            proto.set("constructor", value.clone());
            obj.set("prototype", JsValue::Object(proto));
        }
        value
    }

    /// Define a global binding and mirror it on `globalThis`.
    pub(crate) fn define_global(&self, name: &str, value: JsValue) {
        self.global_env.define(name, value.clone());
        if let Some(obj) = self.global_object.as_object() {
            obj.set(name, value);
        }
    }

    /// Mirror a global-scope definition on `globalThis`.
    fn mirror_global(&self, name: &str, value: &JsValue) {
        if let Some(obj) = self.global_object.as_object() {
            obj.set(name, value.clone());
        }
    }

    /// Read a global binding by name.
    pub(crate) fn global_value(&self, name: &str) -> Option<JsValue> {
        self.global_env
            .get(name)
            .or_else(|| match self.global_object.as_object() {
                Some(obj) => obj.get_own(name),
                None => None,
            })
    }

    /// The `globalThis` / `window` object of this realm.
    pub(crate) fn global_object(&self) -> JsValue {
        self.global_object.clone()
    }

    pub(crate) fn object_prototype_value(&self) -> JsValue {
        self.object_prototype.clone()
    }

    /// The `.prototype` object of a named global constructor,
    /// falling back to `Object.prototype`.
    pub(crate) fn ctor_prototype(&self, ctor_name: &str) -> JsValue {
        match self.global_value(ctor_name) {
            Some(ctor) => match ctor.as_object().and_then(|o| o.get_own("prototype")) {
                Some(proto) if proto.is_object() => proto,
                _ => self.object_prototype.clone(),
            },
            None => self.object_prototype.clone(),
        }
    }

    /// Create a plain object value with the given prototype.
    pub(crate) fn create_object(&self, class: &'static str, prototype: Option<JsValue>) -> JsValue {
        JsValue::Object(JsObject::with_prototype(class, prototype))
    }

    /// Create an array value from elements.
    pub(crate) fn create_array(&self, elements: Vec<JsValue>) -> JsValue {
        let obj = JsObject::with_prototype("Array", Some(self.ctor_prototype("Array")));
        let len = elements.len();
        for (index, element) in elements.into_iter().enumerate() {
            obj.set(index.to_string(), element);
        }
        obj.define_descriptor(
            "length",
            PropDesc::data_attrs(JsValue::Number(len as f64), true, false, true),
        );
        JsValue::Object(obj)
    }

    /// Whether the value is an array (including a Proxy of one).
    pub(crate) fn is_array_value(&self, value: &JsValue) -> bool {
        match value.as_object() {
            Some(obj) => {
                if obj.class() == "Array" {
                    return true;
                }
                match obj.proxy() {
                    Some(slot) => self.is_array_value(&slot.target),
                    None => false,
                }
            }
            None => false,
        }
    }

    /// Create an error object for a named global error constructor.
    pub(crate) fn make_error(&self, error_name: &str, message: String) -> JsValue {
        let class: &'static str = match error_name {
            "TypeError" => "TypeError",
            "RangeError" => "RangeError",
            "ReferenceError" => "ReferenceError",
            "SyntaxError" => "SyntaxError",
            "URIError" => "URIError",
            "EvalError" => "EvalError",
            "AggregateError" => "AggregateError",
            _ => "Error",
        };
        let prototype = self.ctor_prototype(error_name);
        let obj = JsObject::with_prototype(class, Some(prototype));
        obj.set_error_data();
        obj.define_descriptor(
            "message",
            PropDesc::data_attrs(JsValue::String(message), true, false, true),
        );
        JsValue::Object(obj)
    }

    /// The JsValue a caught error binds: the thrown value itself,
    /// or an error object built from an engine error.
    pub(crate) fn thrown_value(&self, error: &FlowError) -> JsValue {
        match error {
            FlowError::Throw(value) => value.clone(),
            FlowError::Suspend { .. } => {
                self.make_error("Error", "async suspension escaped".to_string())
            }
            FlowError::Engine(engine_error) => {
                let (name, message) = match engine_error {
                    VortexError::TypeError(m) => ("TypeError", m.clone()),
                    VortexError::ReferenceError(m) => ("ReferenceError", m.clone()),
                    VortexError::RangeError(m) => ("RangeError", m.clone()),
                    VortexError::SyntaxError(m) => ("SyntaxError", m.clone()),
                    VortexError::Lex { message, .. } | VortexError::Parse { message, .. } => {
                        ("SyntaxError", message.clone())
                    }
                    VortexError::Throw(m) => ("Error", m.clone()),
                    VortexError::Internal(m) => ("Error", m.clone()),
                    VortexError::AllocFailure => ("Error", "allocation failure".to_string()),
                    VortexError::Io(m) => ("Error", m.clone()),
                };
                self.make_error(name, message)
            }
        }
    }

    /// Convert an unwind signal to the public engine error.
    pub(crate) fn flow_to_engine_error(&self, error: FlowError) -> VortexError {
        match error {
            FlowError::Engine(engine_error) => engine_error,
            FlowError::Throw(value) => {
                // A thrown error object surfaces with its own
                // error kind, so runtime-negative expectations
                // (`throw new TypeError()`) match the thrown type.
                if let Some(obj) = value.as_object() {
                    let message = match obj.get_own("message") {
                        Some(JsValue::String(text)) => text,
                        _ => value.to_string(),
                    };
                    return match obj.class() {
                        "TypeError" => VortexError::TypeError(message),
                        "RangeError" => VortexError::RangeError(message),
                        "ReferenceError" => VortexError::ReferenceError(message),
                        "SyntaxError" | "URIError" | "EvalError" => {
                            VortexError::SyntaxError(message)
                        }
                        _ => VortexError::Throw(message),
                    };
                }
                VortexError::Throw(value.to_string())
            }
            FlowError::Suspend { .. } => {
                VortexError::SyntaxError("await outside of an async function".to_string())
            }
        }
    }

    /// Enqueue a microtask job.
    pub(crate) fn enqueue_job(&mut self, job: Job) {
        self.microtasks.push_back(job);
    }

    fn snapshot_exec(&self) -> ExecSnapshot {
        ExecSnapshot {
            env: self.env.clone(),
            this: self.this.clone(),
            await_ctx: self.await_ctx.clone(),
        }
    }

    fn restore_exec(&mut self, snapshot: ExecSnapshot) {
        self.env = snapshot.env;
        self.this = snapshot.this;
        self.await_ctx = snapshot.await_ctx;
    }

    /// Whether the value is callable (including a Proxy whose
    /// target is callable).
    pub(crate) fn is_callable(&self, value: &JsValue) -> bool {
        let Some(obj) = value.as_object() else {
            return false;
        };
        if let Some(slot) = obj.proxy() {
            return self.is_callable(&slot.target);
        }
        obj.callable().is_some()
    }

    /// Whether the value can be used with `new`.
    pub(crate) fn is_constructor(&self, value: &JsValue) -> bool {
        let Some(obj) = value.as_object() else {
            return false;
        };
        if let Some(slot) = obj.proxy() {
            return self.is_constructor(&slot.target);
        }
        match obj.callable() {
            Some(CallableData::Native(_)) | Some(CallableData::Class(_)) => true,
            Some(CallableData::Bound { target, .. }) => self.is_constructor(&target),
            Some(CallableData::User(uf)) => !uf.is_arrow && !uf.is_async,
            None => false,
        }
    }

    /// The argument list for `Function.prototype.apply`: an
    /// array-like's indexed values, or empty for nullish input.
    pub(crate) fn argument_list(&mut self, list: &JsValue) -> FlowResult<Vec<JsValue>> {
        if list.is_nullish() {
            return Ok(Vec::new());
        }
        self.array_like_values(list)
    }

    /// Indexed values of an array-like object (numeric `length`
    /// plus indexed properties), as for `apply` argument lists.
    pub(crate) fn array_like_values(&mut self, value: &JsValue) -> FlowResult<Vec<JsValue>> {
        if let JsValue::String(text) = value {
            return Ok(text
                .chars()
                .map(|c| JsValue::String(c.to_string()))
                .collect());
        }
        if !value.is_object() {
            return Err(type_error(format!("{} is not an object", value.type_of())));
        }
        let length_value = self.get_property(value, "length")?;
        let length_number = self.to_number_value(&length_value)?;
        let len = length_to_usize(length_number)?;
        let mut values = Vec::with_capacity(len);
        for index in 0..len {
            values.push(self.get_property(value, &index.to_string())?);
        }
        Ok(values)
    }
}

#[allow(clippy::wrong_self_convention)]
impl Interpreter {
    /// Format a number the way JS `String(number)` does
    /// (delegates to `value::number::format_number`).
    fn format_number(n: f64) -> String {
        crate::value::number::format_number(n)
    }

    /// ToString conversion, invoking `toString`/`valueOf` on objects.
    pub(crate) fn to_js_string(&mut self, value: &JsValue) -> FlowResult<String> {
        match value {
            JsValue::Undefined => Ok("undefined".to_string()),
            JsValue::Null => Ok("null".to_string()),
            JsValue::Bool(b) => Ok(b.to_string()),
            JsValue::Number(n) => Ok(Self::format_number(*n)),
            JsValue::String(s) => Ok(s.clone()),
            JsValue::Symbol(_) => Err(type_error("cannot convert a Symbol to a string")),
            JsValue::BigInt => Err(type_error("cannot convert a BigInt to a number")),
            JsValue::Object(_) | JsValue::Function(_) => {
                let primitive = self.to_primitive(value, "string")?;
                self.to_js_string(&primitive)
            }
        }
    }

    /// ToPrimitive with the given hint (`"string"` or `"number"`).
    pub(crate) fn to_primitive(&mut self, value: &JsValue, hint: &str) -> FlowResult<JsValue> {
        if !value.is_object() {
            return Ok(value.clone());
        }
        // Exotic @@toPrimitive first (spec step for objects):
        // when present it must be callable and return a
        // non-object; null/undefined means "fall through" to
        // ordinary conversion.
        if let Some(to_prim_key) = self.well_known_key("toPrimitive") {
            let exotic = self.get_property_key(value, &to_prim_key)?;
            if !matches!(exotic, JsValue::Undefined | JsValue::Null) {
                if !self.is_callable(&exotic) {
                    return Err(type_error("Symbol.toPrimitive is not callable"));
                }
                // Spec hint names: "string" and "number" pass
                // through; the default hint is "default".
                let hint_name = if hint == "string" || hint == "number" {
                    hint
                } else {
                    "default"
                };
                let result = self.call_value(
                    exotic,
                    value.clone(),
                    vec![JsValue::String(hint_name.to_string())],
                )?;
                if result.is_object() {
                    return Err(type_error("Cannot convert object to primitive value"));
                }
                return Ok(result);
            }
        }
        let order: [&str; 2] = if hint == "string" {
            ["toString", "valueOf"]
        } else {
            ["valueOf", "toString"]
        };
        for name in order {
            let method = self.get_property(value, name)?;
            if self.is_callable(&method) {
                let result = self.call_value(method, value.clone(), Vec::new())?;
                if !result.is_object() {
                    return Ok(result);
                }
            }
        }
        Err(type_error("Cannot convert object to primitive value"))
    }

    /// ToNumber conversion, invoking user conversion methods.
    pub(crate) fn to_number_value(&mut self, value: &JsValue) -> FlowResult<f64> {
        if value.is_object() {
            let primitive = self.to_primitive(value, "number")?;
            return self.to_number_value(&primitive);
        }
        match value {
            JsValue::Symbol(_) => Err(type_error("Cannot convert a Symbol value to a number")),
            JsValue::BigInt => Err(type_error("Cannot convert a BigInt value to a number")),
            _ => Ok(value.to_number()),
        }
    }

    /// ToPropertyKey: a Symbol stays a symbol key; anything
    /// else is converted to a string key.
    pub(crate) fn to_property_key(&mut self, value: &JsValue) -> FlowResult<PropKey> {
        if let JsValue::String(s) = value {
            return Ok(PropKey::Str(s.clone()));
        }
        if let JsValue::Symbol(data) = value {
            return Ok(PropKey::Sym(data.clone()));
        }
        if value.is_object() {
            let primitive = self.to_primitive(value, "string")?;
            return self.to_property_key(&primitive);
        }
        Ok(PropKey::Str(self.to_js_string(value)?))
    }

    /// Abstract equality (`==`) with ToPrimitive coercion.
    pub(crate) fn abstract_eq(&mut self, left: &JsValue, right: &JsValue) -> FlowResult<bool> {
        if left.strict_eq(right) {
            return Ok(true);
        }
        match (left, right) {
            (JsValue::Null, JsValue::Undefined) | (JsValue::Undefined, JsValue::Null) => Ok(true),
            (JsValue::Number(_), JsValue::String(_)) | (JsValue::String(_), JsValue::Number(_)) => {
                Ok(self.to_number_value(left)? == self.to_number_value(right)?)
            }
            (JsValue::Bool(_), _) => {
                let n = left.to_number();
                self.abstract_eq(&JsValue::Number(n), right)
            }
            (_, JsValue::Bool(_)) => {
                let n = right.to_number();
                self.abstract_eq(left, &JsValue::Number(n))
            }
            (JsValue::Object(_) | JsValue::Function(_), _) if !right.is_object() => {
                let primitive = self.to_primitive(left, "default")?;
                self.abstract_eq(&primitive, right)
            }
            (_, JsValue::Object(_) | JsValue::Function(_)) => {
                let primitive = self.to_primitive(right, "default")?;
                self.abstract_eq(left, &primitive)
            }
            _ => Ok(false),
        }
    }

    /// Invoke a Proxy trap when the handler provides a callable
    /// one. `Ok(None)` means the trap is absent (forward to the
    /// target); a present but non-callable trap is a TypeError.
    pub(crate) fn call_trap(
        &mut self,
        handler: &JsValue,
        trap: &str,
        args: Vec<JsValue>,
    ) -> FlowResult<Option<JsValue>> {
        let method = self.get_property(handler, trap)?;
        if matches!(method, JsValue::Undefined) {
            return Ok(None);
        }
        if !self.is_callable(&method) {
            return Err(type_error(format!("proxy trap '{trap}' is not callable")));
        }
        Ok(Some(self.call_value(method, handler.clone(), args)?))
    }

    fn primitive_prototype(&self, value: &JsValue) -> Option<JsValue> {
        let ctor_name = match value {
            JsValue::String(_) => "String",
            JsValue::Number(_) => "Number",
            JsValue::Bool(_) => "Boolean",
            JsValue::Symbol(_) => "Symbol",
            _ => return None,
        };
        Some(self.ctor_prototype(ctor_name))
    }

    /// String primitive property access (`length`, indices, then
    /// the String prototype chain).
    fn string_get(&mut self, text: &str, key: &str, receiver: JsValue) -> FlowResult<JsValue> {
        if key == "length" {
            return Ok(JsValue::Number(crate::value::string::utf16_len(text) as f64));
        }
        if let Ok(index) = key.parse::<usize>() {
            if index.to_string() == key {
                if let Some(unit) = crate::value::string::char_code_at(text, index) {
                    let ch = crate::value::string::from_char_code(unit);
                    return Ok(JsValue::String(ch));
                }
                return Ok(JsValue::Undefined);
            }
        }
        let proto = self.ctor_prototype("String");
        self.get_with_receiver(&proto, key, receiver)
    }

    /// Property read with an explicit receiver (getters observe
    /// the receiver as `this`, Proxy `get` traps included).
    pub(crate) fn get_with_receiver(
        &mut self,
        base: &JsValue,
        key: &str,
        receiver: JsValue,
    ) -> FlowResult<JsValue> {
        self.get_with_receiver_key(base, &PropKey::Str(key.to_string()), receiver)
    }

    /// Property read by a string-or-symbol key.
    pub(crate) fn get_with_receiver_key(
        &mut self,
        base: &JsValue,
        key: &PropKey,
        receiver: JsValue,
    ) -> FlowResult<JsValue> {
        let key_label = key.label();
        match base {
            JsValue::Undefined => Err(type_error(format!(
                "Cannot read properties of undefined (reading '{key_label}')"
            ))),
            JsValue::Null => Err(type_error(format!(
                "Cannot read properties of null (reading '{key_label}')"
            ))),
            JsValue::String(text) => match key.as_str() {
                Some(s) => self.string_get(text, s, receiver),
                None => {
                    let proto = self.ctor_prototype("String");
                    self.get_with_receiver_key(&proto, key, receiver)
                }
            },
            JsValue::Number(_) | JsValue::Bool(_) | JsValue::Symbol(_) => {
                match self.primitive_prototype(base) {
                    Some(proto) => self.get_with_receiver_key(&proto, key, receiver),
                    None => Ok(JsValue::Undefined),
                }
            }
            JsValue::BigInt => Err(type_error(format!(
                "Cannot read properties of {} (reading '{key_label}')",
                base.type_of()
            ))),
            JsValue::Object(obj) | JsValue::Function(obj) => {
                let obj = obj.clone();
                if let Some(slot) = obj.proxy() {
                    let args = vec![slot.target.clone(), key.to_value(), receiver.clone()];
                    if let Some(result) = self.call_trap(&slot.handler, "get", args)? {
                        return Ok(result);
                    }
                    return self.get_with_receiver_key(&slot.target, key, receiver);
                }
                // Boxed `String` objects expose length and indices
                // from their primitive payload.
                if obj.class() == "String" {
                    if let Some(JsValue::String(text)) = obj.primitive_value() {
                        if key.as_str() == Some("length") {
                            return Ok(JsValue::Number(
                                crate::value::string::utf16_len(&text) as f64
                            ));
                        }
                        if let Some(key_str) = key.as_str() {
                            if let Ok(index) = key_str.parse::<usize>() {
                                if index.to_string() == key_str {
                                    if let Some(unit) =
                                        crate::value::string::char_code_at(&text, index)
                                    {
                                        return Ok(JsValue::String(
                                            crate::value::string::from_char_code(unit),
                                        ));
                                    }
                                    return Ok(JsValue::Undefined);
                                }
                            }
                        }
                    }
                }
                if let Some(desc) = obj.own_descriptor_key(key) {
                    if let Some(getter) = desc.getter() {
                        if self.is_callable(&getter) {
                            return self.call_value(getter, receiver, Vec::new());
                        }
                        if desc.is_accessor() {
                            return Ok(JsValue::Undefined);
                        }
                    }
                    if let Some(value) = desc.data_value() {
                        return Ok(value);
                    }
                    return Ok(JsValue::Undefined);
                }
                match obj.prototype_value() {
                    Some(proto) => self.get_with_receiver_key(&proto, key, receiver),
                    None => Ok(JsValue::Undefined),
                }
            }
        }
    }

    /// Ordinary property read (`receiver` is the base).
    pub(crate) fn get_property(&mut self, base: &JsValue, key: &str) -> FlowResult<JsValue> {
        self.get_with_receiver(base, key, base.clone())
    }

    /// Ordinary property read by a string-or-symbol key.
    pub(crate) fn get_property_key(
        &mut self,
        base: &JsValue,
        key: &PropKey,
    ) -> FlowResult<JsValue> {
        self.get_with_receiver_key(base, key, base.clone())
    }

    /// Find a descriptor by string-or-symbol key, walking the
    /// prototype chain.
    fn find_descriptor_in_chain_key(
        &self,
        base: &JsObject,
        key: &PropKey,
    ) -> Option<(JsValue, PropDesc)> {
        let mut current: Option<JsValue> = Some(JsValue::Object(base.clone()));
        let mut guard = 0;
        while let Some(value) = current {
            guard += 1;
            if guard > 10_000 {
                return None;
            }
            let obj = value.as_object()?;
            if let Some(desc) = obj.own_descriptor_key(key) {
                return Some((value.clone(), desc));
            }
            current = obj.prototype_value();
        }
        None
    }

    /// Array `length` synchronisation after a successful index
    /// definition (string keys only; symbol keys never index).
    fn sync_array_length_key(&self, obj: &JsObject, key: &PropKey) {
        let Some(key) = key.as_str() else {
            return;
        };
        if obj.class() != "Array" {
            return;
        }
        if key == "length" {
            return;
        }
        if let Ok(index) = key.parse::<usize>() {
            if index.to_string() != key {
                return;
            }
            let current = match obj.get_own("length") {
                Some(JsValue::Number(n)) => n as usize,
                _ => 0,
            };
            if index >= current {
                obj.define_descriptor(
                    "length",
                    PropDesc::data_attrs(JsValue::Number((index + 1) as f64), true, false, true),
                );
            }
        }
    }

    pub(crate) fn set_with_receiver(
        &mut self,
        base: &JsValue,
        key: &str,
        value: JsValue,
        receiver: JsValue,
    ) -> FlowResult<bool> {
        self.set_with_receiver_key(base, &PropKey::Str(key.to_string()), value, receiver)
    }

    /// Property write by a string-or-symbol key.
    pub(crate) fn set_with_receiver_key(
        &mut self,
        base: &JsValue,
        key: &PropKey,
        value: JsValue,
        receiver: JsValue,
    ) -> FlowResult<bool> {
        let key_label = key.label();
        let key_str = key.as_str();
        match base {
            JsValue::Undefined => Err(type_error(format!(
                "Cannot set properties of undefined (setting '{key_label}')"
            ))),
            JsValue::Null => Err(type_error(format!(
                "Cannot set properties of null (setting '{key_label}')"
            ))),
            JsValue::String(_) | JsValue::Number(_) | JsValue::Bool(_) | JsValue::Symbol(_) => {
                Ok(false)
            }
            JsValue::BigInt => Err(type_error(format!(
                "Cannot set properties of {} (setting '{key_label}')",
                base.type_of()
            ))),
            JsValue::Object(obj) | JsValue::Function(obj) => {
                let obj = obj.clone();
                if let Some(slot) = obj.proxy() {
                    let args = vec![
                        slot.target.clone(),
                        key.to_value(),
                        value.clone(),
                        receiver.clone(),
                    ];
                    if let Some(result) = self.call_trap(&slot.handler, "set", args)? {
                        return Ok(result.to_boolean());
                    }
                    // No trap: ordinary set on the target with the
                    // target as receiver (see module notes).
                    let target = slot.target.clone();
                    return self.set_with_receiver_key(&target, key, value, target.clone());
                }
                if obj.class() == "Array" && key_str == Some("length") {
                    let number = self.to_number_value(&value)?;
                    // ArraySetLength: the value must already be a
                    // uint32 (`len = ToUint32(num)`; a mismatch is
                    // a RangeError rather than silent truncation
                    // or clearing the array).
                    let uint32 = if number.is_nan() || number.is_infinite() || number == 0.0 {
                        0.0
                    } else {
                        let wrapped = number % 4_294_967_296.0;
                        (if wrapped < 0.0 {
                            wrapped + 4_294_967_296.0
                        } else {
                            wrapped
                        })
                        .trunc()
                    };
                    if number != uint32 {
                        return Err(FlowError::Engine(VortexError::RangeError(
                            "Invalid array length".to_string(),
                        )));
                    }
                    let new_len = uint32;
                    let target_obj = receiver
                        .as_object()
                        .filter(|r| r.same_object(&obj))
                        .cloned()
                        .unwrap_or_else(|| obj.clone());
                    // A non-writable `length` (e.g. frozen array)
                    // rejects the write instead of being silently
                    // redefined.
                    if let Some(desc) = target_obj.own_descriptor("length") {
                        if !desc.is_writable() {
                            return Ok(false);
                        }
                    }
                    let old_len = match target_obj.get_own("length") {
                        Some(JsValue::Number(n)) => n as usize,
                        _ => 0,
                    };
                    target_obj.define_descriptor(
                        "length",
                        PropDesc::data_attrs(JsValue::Number(new_len), true, false, true),
                    );
                    if (new_len as usize) < old_len {
                        for index in (new_len as usize)..old_len {
                            target_obj.delete(&index.to_string());
                        }
                    }
                    return Ok(true);
                }
                if obj.class() == "String" && obj.primitive_value().is_some() {
                    let is_index = key_str
                        .map(|s| {
                            s.parse::<usize>()
                                .map(|i| i.to_string() == s)
                                .unwrap_or(false)
                        })
                        .unwrap_or(false);
                    if key_str == Some("length") || is_index {
                        return Ok(false);
                    }
                }
                let receiver_obj = receiver.as_object().cloned();
                match obj.own_descriptor_key(key) {
                    Some(desc) if desc.is_accessor() => match desc.setter() {
                        Some(setter) if self.is_callable(&setter) => {
                            self.call_value(setter, receiver.clone(), vec![value])?;
                            Ok(true)
                        }
                        _ => Ok(false),
                    },
                    Some(desc) => {
                        if !desc.is_writable() {
                            return Ok(false);
                        }
                        match &receiver_obj {
                            Some(target) => {
                                if !target.is_extensible() && !target.same_object(&obj) {
                                    return Ok(false);
                                }
                                target.define_descriptor_key(
                                    key,
                                    PropDesc::data_attrs(value, true, true, true),
                                );
                                self.sync_array_length_key(target, key);
                                Ok(true)
                            }
                            None => Ok(false),
                        }
                    }
                    None => {
                        // Look for a setter or a non-writable data
                        // property up the prototype chain.
                        let mut current = obj.prototype_value();
                        let mut guard = 0;
                        while let Some(proto_value) = current {
                            guard += 1;
                            if guard > 10_000 {
                                break;
                            }
                            let Some(proto_obj) = proto_value.as_object() else {
                                break;
                            };
                            let proto_obj = proto_obj.clone();
                            if proto_obj.proxy().is_some() {
                                // A Proxy in the chain: forward the
                                // set through it with the receiver.
                                return self.set_with_receiver_key(
                                    &proto_value,
                                    key,
                                    value,
                                    receiver,
                                );
                            }
                            if let Some(desc) = proto_obj.own_descriptor_key(key) {
                                if desc.is_accessor() {
                                    return match desc.setter() {
                                        Some(setter) if self.is_callable(&setter) => {
                                            self.call_value(setter, receiver.clone(), vec![value])?;
                                            Ok(true)
                                        }
                                        _ => Ok(false),
                                    };
                                }
                                if !desc.is_writable() {
                                    return Ok(false);
                                }
                                break;
                            }
                            current = proto_obj.prototype_value();
                        }
                        match &receiver_obj {
                            Some(target) => {
                                if !target.is_extensible() {
                                    return Ok(false);
                                }
                                target.define_descriptor_key(
                                    key,
                                    PropDesc::data_attrs(value, true, true, true),
                                );
                                self.sync_array_length_key(target, key);
                                Ok(true)
                            }
                            None => Ok(false),
                        }
                    }
                }
            }
        }
    }

    /// Ordinary property write. Returns false when the write was
    /// rejected (non-writable, non-extensible, setter-less
    /// accessor); sloppy-mode assignment still yields the RHS.
    pub(crate) fn set_property(
        &mut self,
        base: &JsValue,
        key: &str,
        value: JsValue,
    ) -> FlowResult<bool> {
        self.set_with_receiver(base, key, value, base.clone())
    }

    /// Ordinary property write by a string-or-symbol key.
    pub(crate) fn set_property_key(
        &mut self,
        base: &JsValue,
        key: &PropKey,
        value: JsValue,
    ) -> FlowResult<bool> {
        self.set_with_receiver_key(base, key, value, base.clone())
    }

    /// `in` operator semantics.
    pub(crate) fn has_property(&mut self, base: &JsValue, key: &str) -> FlowResult<bool> {
        self.has_property_key(base, &PropKey::Str(key.to_string()))
    }

    /// `in` operator semantics for a string-or-symbol key.
    pub(crate) fn has_property_key(&mut self, base: &JsValue, key: &PropKey) -> FlowResult<bool> {
        let key_label = key.label();
        match base {
            JsValue::Undefined => Err(type_error(format!(
                "Cannot use 'in' operator to search for '{key_label}' in undefined"
            ))),
            JsValue::Null => Err(type_error(format!(
                "Cannot use 'in' operator to search for '{key_label}' in null"
            ))),
            JsValue::String(text) => {
                if let Some(key) = key.as_str() {
                    if key == "length" {
                        return Ok(true);
                    }
                    if let Ok(index) = key.parse::<usize>() {
                        if index.to_string() == key {
                            return Ok(index < crate::value::string::utf16_len(text));
                        }
                    }
                }
                let proto = self.ctor_prototype("String");
                self.has_property_key(&proto, key)
            }
            JsValue::Number(_) | JsValue::Bool(_) | JsValue::Symbol(_) => {
                match self.primitive_prototype(base) {
                    Some(proto) => self.has_property_key(&proto, key),
                    None => Ok(false),
                }
            }
            JsValue::Object(obj) | JsValue::Function(obj) => {
                let obj = obj.clone();
                if let Some(slot) = obj.proxy() {
                    let args = vec![slot.target.clone(), key.to_value()];
                    if let Some(result) = self.call_trap(&slot.handler, "has", args)? {
                        return Ok(result.to_boolean());
                    }
                    return self.has_property_key(&slot.target, key);
                }
                // Boxed `String` objects expose length and
                // indices as own properties (the get path
                // already reads them virtually), so `in` and
                // HasProperty see them too.
                if obj.class() == "String" {
                    if let Some(JsValue::String(text)) = obj.primitive_value() {
                        if let Some(key_str) = key.as_str() {
                            if key_str == "length" {
                                return Ok(true);
                            }
                            if let Ok(index) = key_str.parse::<usize>() {
                                if index.to_string() == key_str {
                                    return Ok(index < crate::value::string::utf16_len(&text));
                                }
                            }
                        }
                    }
                }
                Ok(self.find_descriptor_in_chain_key(&obj, key).is_some())
            }
            JsValue::BigInt => Ok(false),
        }
    }

    /// `hasOwnProperty` semantics for a string-or-symbol key.
    pub(crate) fn has_own_property_key(
        &mut self,
        base: &JsValue,
        key: &PropKey,
    ) -> FlowResult<bool> {
        match base {
            JsValue::Undefined => Err(type_error("Cannot convert undefined or null to object")),
            JsValue::Null => Err(type_error("Cannot convert undefined or null to object")),
            JsValue::String(text) => {
                if let Some(key) = key.as_str() {
                    if key == "length" {
                        return Ok(true);
                    }
                    if let Ok(index) = key.parse::<usize>() {
                        if index.to_string() == key {
                            return Ok(index < crate::value::string::utf16_len(text));
                        }
                    }
                }
                Ok(false)
            }
            JsValue::Number(_) | JsValue::Bool(_) => Ok(false),
            JsValue::Object(obj) | JsValue::Function(obj) => {
                let obj = obj.clone();
                if obj.proxy().is_some() {
                    return Ok(self.get_own_property_descriptor_key(base, key)?.is_some());
                }
                // Boxed `String` length/indices are own
                // properties, matching the get path.
                if obj.class() == "String" {
                    if let Some(JsValue::String(text)) = obj.primitive_value() {
                        if let Some(key_str) = key.as_str() {
                            if key_str == "length" {
                                return Ok(true);
                            }
                            if let Ok(index) = key_str.parse::<usize>() {
                                if index.to_string() == key_str {
                                    return Ok(index < crate::value::string::utf16_len(&text));
                                }
                            }
                        }
                    }
                }
                Ok(obj.has_own_key(key))
            }
            JsValue::Symbol(_) | JsValue::BigInt => Ok(false),
        }
    }

    /// `delete` semantics.
    pub(crate) fn delete_property(&mut self, base: &JsValue, key: &str) -> FlowResult<bool> {
        self.delete_property_key(base, &PropKey::Str(key.to_string()))
    }

    /// `delete` semantics for a string-or-symbol key.
    pub(crate) fn delete_property_key(
        &mut self,
        base: &JsValue,
        key: &PropKey,
    ) -> FlowResult<bool> {
        match base {
            JsValue::Undefined => Err(type_error("Cannot convert undefined or null to object")),
            JsValue::Null => Err(type_error("Cannot convert undefined or null to object")),
            JsValue::String(text) => {
                if let Some(key) = key.as_str() {
                    if key == "length" {
                        return Ok(false);
                    }
                    if let Ok(index) = key.parse::<usize>() {
                        if index.to_string() == key && index < crate::value::string::utf16_len(text)
                        {
                            return Ok(false);
                        }
                    }
                }
                Ok(true)
            }
            JsValue::Number(_) | JsValue::Bool(_) => Ok(true),
            JsValue::Object(obj) | JsValue::Function(obj) => {
                let obj = obj.clone();
                if let Some(slot) = obj.proxy() {
                    let args = vec![slot.target.clone(), key.to_value()];
                    if let Some(result) = self.call_trap(&slot.handler, "deleteProperty", args)? {
                        return Ok(result.to_boolean());
                    }
                    return self.delete_property_key(&slot.target, key);
                }
                match obj.own_descriptor_key(key) {
                    Some(desc) => {
                        if desc.is_configurable() {
                            obj.delete_key(key);
                            Ok(true)
                        } else {
                            Ok(false)
                        }
                    }
                    None => Ok(true),
                }
            }
            JsValue::Symbol(_) | JsValue::BigInt => Ok(true),
        }
    }

    /// Own string property keys (`Object.getOwnPropertyNames`).
    pub(crate) fn own_property_keys(&mut self, base: &JsValue) -> FlowResult<Vec<String>> {
        Ok(self
            .own_property_keys_all(base)?
            .into_iter()
            .filter_map(|key| match key {
                PropKey::Str(s) => Some(s),
                PropKey::Sym(_) => None,
            })
            .collect())
    }

    /// Own property keys, string and symbol (`Reflect.ownKeys`).
    pub(crate) fn own_property_keys_all(&mut self, base: &JsValue) -> FlowResult<Vec<PropKey>> {
        match base {
            JsValue::Undefined => Err(type_error("Cannot convert undefined or null to object")),
            JsValue::Null => Err(type_error("Cannot convert undefined or null to object")),
            JsValue::String(text) => {
                let mut keys: Vec<PropKey> = (0..crate::value::string::utf16_len(text))
                    .map(|i| PropKey::Str(i.to_string()))
                    .collect();
                keys.push(PropKey::Str("length".to_string()));
                Ok(keys)
            }
            JsValue::Number(_) | JsValue::Bool(_) => Ok(Vec::new()),
            JsValue::Object(obj) | JsValue::Function(obj) => {
                let obj = obj.clone();
                if let Some(slot) = obj.proxy() {
                    let args = vec![slot.target.clone()];
                    if let Some(result) = self.call_trap(&slot.handler, "ownKeys", args)? {
                        return self.key_list_from_all(&result);
                    }
                    return self.own_property_keys_all(&slot.target);
                }
                Ok(obj.own_keys_all())
            }
            JsValue::Symbol(_) | JsValue::BigInt => Ok(Vec::new()),
        }
    }

    fn key_list_from_all(&mut self, value: &JsValue) -> FlowResult<Vec<PropKey>> {
        let values = self.iterable_values(value)?;
        let mut keys = Vec::new();
        for item in values {
            match &item {
                JsValue::String(s) => keys.push(PropKey::Str(s.clone())),
                JsValue::Symbol(data) => keys.push(PropKey::Sym(data.clone())),
                _ => {
                    return Err(type_error(
                        "proxy ownKeys trap returned a non-string/symbol key",
                    ))
                }
            }
        }
        Ok(keys)
    }

    /// Own enumerable string keys, honouring Proxy traps.
    pub(crate) fn enumerable_own_keys(&mut self, base: &JsValue) -> FlowResult<Vec<String>> {
        Ok(self
            .enumerable_own_keys_all(base)?
            .into_iter()
            .filter_map(|key| match key {
                PropKey::Str(s) => Some(s),
                PropKey::Sym(_) => None,
            })
            .collect())
    }

    /// Own enumerable keys, string and symbol, honouring Proxy
    /// traps (`Object.assign` and object spread copy both).
    pub(crate) fn enumerable_own_keys_all(&mut self, base: &JsValue) -> FlowResult<Vec<PropKey>> {
        match base {
            JsValue::String(text) => Ok((0..crate::value::string::utf16_len(text))
                .map(|i| PropKey::Str(i.to_string()))
                .collect()),
            JsValue::Object(obj) | JsValue::Function(obj) => {
                let obj = obj.clone();
                if obj.proxy().is_some() {
                    let mut result = Vec::new();
                    for key in self.own_property_keys_all(base)? {
                        if let Some(desc) = self.get_own_property_descriptor_key(base, &key)? {
                            if desc.is_enumerable() {
                                result.push(key);
                            }
                        }
                    }
                    return Ok(result);
                }
                Ok(obj.own_enumerable_keys_all())
            }
            _ => Ok(Vec::new()),
        }
    }

    /// `Object.getPrototypeOf` semantics.
    pub(crate) fn get_prototype_of(&mut self, base: &JsValue) -> FlowResult<JsValue> {
        match base {
            JsValue::Undefined => Err(type_error("Cannot convert undefined or null to object")),
            JsValue::Null => Err(type_error("Cannot convert undefined or null to object")),
            JsValue::String(_) | JsValue::Number(_) | JsValue::Bool(_) | JsValue::Symbol(_) => {
                Ok(self.primitive_prototype(base).unwrap_or(JsValue::Null))
            }
            JsValue::Object(obj) | JsValue::Function(obj) => {
                let obj = obj.clone();
                if let Some(slot) = obj.proxy() {
                    let args = vec![slot.target.clone()];
                    if let Some(result) = self.call_trap(&slot.handler, "getPrototypeOf", args)? {
                        if result.is_object() || matches!(result, JsValue::Null) {
                            return Ok(result);
                        }
                        return Err(type_error(
                            "proxy getPrototypeOf trap returned a non-object",
                        ));
                    }
                    return self.get_prototype_of(&slot.target);
                }
                Ok(obj.prototype_value().unwrap_or(JsValue::Null))
            }
            JsValue::BigInt => Ok(JsValue::Null),
        }
    }

    /// `Reflect.setPrototypeOf` semantics: false instead of a
    /// throw when the prototype is invalid or cyclic.
    pub(crate) fn set_prototype_of(
        &mut self,
        base: &JsValue,
        proto: Option<JsValue>,
    ) -> FlowResult<bool> {
        let proto_value = proto.clone().unwrap_or(JsValue::Null);
        if !proto_value.is_object() && !matches!(proto_value, JsValue::Null) {
            return Ok(false);
        }
        let Some(obj) = base.as_object().cloned() else {
            return Err(type_error("Cannot convert undefined or null to object"));
        };
        if let Some(slot) = obj.proxy() {
            let args = vec![slot.target.clone(), proto_value.clone()];
            if let Some(result) = self.call_trap(&slot.handler, "setPrototypeOf", args)? {
                return Ok(result.to_boolean());
            }
            return self.set_prototype_of(&slot.target, proto);
        }
        // Cyclic prototype check.
        let mut current = proto.clone();
        let mut guard = 0;
        while let Some(value) = current {
            guard += 1;
            if guard > 10_000 {
                return Ok(false);
            }
            if let Some(other) = value.as_object() {
                if other.same_object(&obj) {
                    return Ok(false);
                }
                current = other.prototype_value();
            } else {
                break;
            }
        }
        obj.set_prototype_value(proto);
        Ok(true)
    }

    /// Extensibility query, Proxy-aware.
    pub(crate) fn is_extensible_of(&mut self, base: &JsValue) -> FlowResult<bool> {
        let Some(obj) = base.as_object().cloned() else {
            return Ok(false);
        };
        if let Some(slot) = obj.proxy() {
            let args = vec![slot.target.clone()];
            if let Some(result) = self.call_trap(&slot.handler, "isExtensible", args)? {
                return Ok(result.to_boolean());
            }
            return self.is_extensible_of(&slot.target);
        }
        Ok(obj.is_extensible())
    }

    /// `preventExtensions`, Proxy-aware.
    pub(crate) fn prevent_extensions_of(&mut self, base: &JsValue) -> FlowResult<bool> {
        let Some(obj) = base.as_object().cloned() else {
            return Err(type_error("Cannot prevent extensions of a non-object"));
        };
        if let Some(slot) = obj.proxy() {
            let args = vec![slot.target.clone()];
            if let Some(result) = self.call_trap(&slot.handler, "preventExtensions", args)? {
                return Ok(result.to_boolean());
            }
            return self.prevent_extensions_of(&slot.target);
        }
        obj.set_extensible(false);
        Ok(true)
    }

    /// Read an own descriptor, Proxy-aware.
    /// Read an own descriptor by string-or-symbol key, Proxy-aware.
    pub(crate) fn get_own_property_descriptor_key(
        &mut self,
        base: &JsValue,
        key: &PropKey,
    ) -> FlowResult<Option<PropDesc>> {
        match base {
            JsValue::Object(obj) | JsValue::Function(obj) => {
                let obj = obj.clone();
                if let Some(slot) = obj.proxy() {
                    let args = vec![slot.target.clone(), key.to_value()];
                    if let Some(result) =
                        self.call_trap(&slot.handler, "getOwnPropertyDescriptor", args)?
                    {
                        if matches!(result, JsValue::Undefined) {
                            return Ok(None);
                        }
                        return Ok(Some(self.descriptor_from_object(&result)?));
                    }
                    return self.get_own_property_descriptor_key(&slot.target, key);
                }
                Ok(obj.own_descriptor_key(key))
            }
            JsValue::String(text) => {
                let Some(key) = key.as_str() else {
                    return Ok(None);
                };
                if key == "length" {
                    return Ok(Some(PropDesc::data_attrs(
                        JsValue::Number(crate::value::string::utf16_len(text) as f64),
                        false,
                        false,
                        false,
                    )));
                }
                if let Ok(index) = key.parse::<usize>() {
                    if index.to_string() == key && index < crate::value::string::utf16_len(text) {
                        let unit = crate::value::string::char_code_at(text, index)
                            .map(crate::value::string::from_char_code)
                            .unwrap_or_default();
                        return Ok(Some(PropDesc::data_attrs(
                            JsValue::String(unit),
                            false,
                            true,
                            false,
                        )));
                    }
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// Build a descriptor object value from a descriptor.
    pub(crate) fn descriptor_to_object(&self, desc: &PropDesc) -> JsValue {
        let obj = JsObject::with_prototype("Object", Some(self.object_prototype.clone()));
        let enumerable = desc.is_enumerable();
        let configurable = desc.is_configurable();
        obj.set("enumerable", JsValue::Bool(enumerable));
        obj.set("configurable", JsValue::Bool(configurable));
        if desc.is_accessor() {
            obj.set("get", desc.getter().unwrap_or(JsValue::Undefined));
            obj.set("set", desc.setter().unwrap_or(JsValue::Undefined));
        } else {
            obj.set("value", desc.data_value().unwrap_or(JsValue::Undefined));
            obj.set("writable", JsValue::Bool(desc.is_writable()));
        }
        JsValue::Object(obj)
    }

    /// Parse a descriptor object into a full descriptor, with
    /// unspecified fields taking the defineProperty defaults.
    pub(crate) fn descriptor_from_object(&mut self, desc_obj: &JsValue) -> FlowResult<PropDesc> {
        let spec = self.descriptor_spec_from_object(desc_obj)?;
        Ok(spec.to_descriptor())
    }

    /// Parse a descriptor object keeping which fields were
    /// specified, for merging with an existing descriptor.
    pub(crate) fn descriptor_spec_from_object(
        &mut self,
        desc_obj: &JsValue,
    ) -> FlowResult<DescSpec> {
        if !desc_obj.is_object() {
            return Err(type_error("Property descriptor must be an object"));
        }
        let has = |interp: &mut Interpreter, name: &str| interp.has_property(desc_obj, name);
        let mut spec = DescSpec::default();
        if has(self, "get")? {
            let get = self.get_property(desc_obj, "get")?;
            spec.get = Some(accessor_fn(self, &get, "Getter")?);
        }
        if has(self, "set")? {
            let set = self.get_property(desc_obj, "set")?;
            spec.set = Some(accessor_fn(self, &set, "Setter")?);
        }
        if (spec.get.is_some() || spec.set.is_some())
            && (has(self, "value")? || has(self, "writable")?)
        {
            return Err(type_error(
                "Invalid property descriptor. Cannot both specify accessors and a value or writable attribute",
            ));
        }
        if has(self, "value")? {
            spec.value = Some(self.get_property(desc_obj, "value")?);
        }
        if has(self, "writable")? {
            spec.writable = Some(self.get_property(desc_obj, "writable")?.to_boolean());
        }
        if has(self, "enumerable")? {
            spec.enumerable = Some(self.get_property(desc_obj, "enumerable")?.to_boolean());
        }
        if has(self, "configurable")? {
            spec.configurable = Some(self.get_property(desc_obj, "configurable")?.to_boolean());
        }
        Ok(spec)
    }

    /// `Object.defineProperty` semantics from a descriptor object
    /// for a string-or-symbol key: merge with the existing
    /// descriptor where present, then define. Returns false
    /// (rather than throwing) when the change violates a
    /// non-configurable property.
    pub(crate) fn define_property_from_object_key(
        &mut self,
        base: &JsValue,
        key: &PropKey,
        desc_obj: &JsValue,
    ) -> FlowResult<bool> {
        let Some(obj) = base.as_object().cloned() else {
            return Err(type_error("Cannot define property on a non-object"));
        };
        let spec = self.descriptor_spec_from_object(desc_obj)?;
        if let Some(slot) = obj.proxy() {
            let args = vec![slot.target.clone(), key.to_value(), desc_obj.clone()];
            if let Some(result) = self.call_trap(&slot.handler, "defineProperty", args)? {
                return Ok(result.to_boolean());
            }
            return self.define_property_from_object_key(&slot.target, key, desc_obj);
        }
        let merged = match obj.own_descriptor_key(key) {
            Some(existing) => merge_descriptor(&existing, &spec),
            None => spec.to_descriptor(),
        };
        if !obj.is_extensible() && !obj.has_own_key(key) {
            return Ok(false);
        }
        if let Some(existing) = obj.own_descriptor_key(key) {
            if !existing.is_configurable() && !descriptor_change_allowed(&existing, &merged) {
                return Ok(false);
            }
        }
        obj.define_descriptor_key(key, merged);
        self.sync_array_length_key(&obj, key);
        Ok(true)
    }
}

/// A parsed property descriptor object that remembers which
/// fields were specified (outer `None` = absent).
#[derive(Debug, Default)]
pub(crate) struct DescSpec {
    pub value: Option<JsValue>,
    pub writable: Option<bool>,
    pub get: Option<Option<JsValue>>,
    pub set: Option<Option<JsValue>>,
    pub enumerable: Option<bool>,
    pub configurable: Option<bool>,
}

impl DescSpec {
    fn is_accessor(&self) -> bool {
        self.get.is_some() || self.set.is_some()
    }

    /// Materialise with defineProperty defaults (false/undefined).
    pub(crate) fn to_descriptor(&self) -> PropDesc {
        let enumerable = self.enumerable.unwrap_or(false);
        let configurable = self.configurable.unwrap_or(false);
        if self.is_accessor() {
            PropDesc::accessor(
                self.get.clone().flatten(),
                self.set.clone().flatten(),
                enumerable,
                configurable,
            )
        } else {
            PropDesc::data_attrs(
                self.value.clone().unwrap_or(JsValue::Undefined),
                self.writable.unwrap_or(false),
                enumerable,
                configurable,
            )
        }
    }
}

fn accessor_fn(
    interp: &mut Interpreter,
    value: &JsValue,
    which: &str,
) -> FlowResult<Option<JsValue>> {
    if matches!(value, JsValue::Undefined | JsValue::Null) {
        return Ok(None);
    }
    if interp.is_callable(value) {
        return Ok(Some(value.clone()));
    }
    Err(type_error(format!(
        "{which} must be a function or undefined"
    )))
}

/// Merge a descriptor spec onto an existing descriptor: fields
/// the spec does not mention keep their existing values.
fn merge_descriptor(existing: &PropDesc, spec: &DescSpec) -> PropDesc {
    let enumerable = spec.enumerable.unwrap_or_else(|| existing.is_enumerable());
    let configurable = spec
        .configurable
        .unwrap_or_else(|| existing.is_configurable());
    if spec.is_accessor() {
        let get = match &spec.get {
            Some(field) => field.clone(),
            None => existing.getter(),
        };
        let set = match &spec.set {
            Some(field) => field.clone(),
            None => existing.setter(),
        };
        PropDesc::accessor(get, set, enumerable, configurable)
    } else if spec.value.is_some() || spec.writable.is_some() {
        let value = match &spec.value {
            Some(value) => value.clone(),
            None => existing.data_value().unwrap_or(JsValue::Undefined),
        };
        let writable = spec.writable.unwrap_or_else(|| existing.is_writable());
        PropDesc::data_attrs(value, writable, enumerable, configurable)
    } else {
        // Only enumerability/configurability (or nothing) changes.
        if existing.is_accessor() {
            PropDesc::accessor(
                existing.getter(),
                existing.setter(),
                enumerable,
                configurable,
            )
        } else {
            PropDesc::data_attrs(
                existing.data_value().unwrap_or(JsValue::Undefined),
                existing.is_writable(),
                enumerable,
                configurable,
            )
        }
    }
}

fn same_value(left: &JsValue, right: &JsValue) -> bool {
    if left.strict_eq(right) {
        return true;
    }
    matches!(
        (left, right),
        (JsValue::Number(a), JsValue::Number(b)) if a.is_nan() && b.is_nan()
    )
}

/// Whether changing `existing` (non-configurable) into `merged`
/// is permitted.
fn descriptor_change_allowed(existing: &PropDesc, merged: &PropDesc) -> bool {
    if merged.is_configurable() {
        return false;
    }
    if merged.is_enumerable() != existing.is_enumerable() {
        return false;
    }
    if merged.is_accessor() != existing.is_accessor() {
        return false;
    }
    if existing.is_accessor() {
        return same_value(
            &existing.getter().unwrap_or(JsValue::Undefined),
            &merged.getter().unwrap_or(JsValue::Undefined),
        ) && same_value(
            &existing.setter().unwrap_or(JsValue::Undefined),
            &merged.setter().unwrap_or(JsValue::Undefined),
        );
    }
    if !existing.is_writable() {
        if merged.is_writable() {
            return false;
        }
        return same_value(
            &existing.data_value().unwrap_or(JsValue::Undefined),
            &merged.data_value().unwrap_or(JsValue::Undefined),
        );
    }
    true
}

/// The JS `length` of a parameter list: parameters before the
/// first default or rest parameter.
fn parameter_length(params: &[Param]) -> usize {
    let mut count = 0;
    for param in params {
        if param.default.is_some() || matches!(param.pattern, BindingPattern::Rest(_)) {
            break;
        }
        count += 1;
    }
    count
}

pub(crate) fn first_arg(args: &[JsValue]) -> JsValue {
    args.first().cloned().unwrap_or(JsValue::Undefined)
}

/// Names bound by a binding pattern.
fn collect_pattern_names(pattern: &BindingPattern, out: &mut Vec<String>) {
    match pattern {
        BindingPattern::Identifier(name) => out.push(name.clone()),
        BindingPattern::Array(elements) => {
            for element in elements.iter().flatten() {
                collect_pattern_names(&element.pattern, out);
            }
        }
        BindingPattern::Object(properties) => {
            for property in properties {
                collect_pattern_names(&property.pattern, out);
            }
        }
        BindingPattern::Rest(inner) => collect_pattern_names(inner, out),
    }
}

impl Interpreter {
    fn enter_call(&mut self) -> FlowResult<()> {
        self.call_depth += 1;
        if self.call_depth > MAX_CALL_DEPTH {
            self.call_depth -= 1;
            return Err(FlowError::Engine(VortexError::RangeError(
                "Maximum call stack size exceeded".to_string(),
            )));
        }
        Ok(())
    }

    fn leave_call(&mut self) {
        self.call_depth = self.call_depth.saturating_sub(1);
    }

    /// The `this` a user function observes: arrows keep their
    /// captured value; sloppy calls substitute the global object
    /// for nullish receivers.
    fn resolve_this(&self, uf: &UserFunction, this_arg: JsValue) -> JsValue {
        if uf.is_arrow {
            return uf.captured_this.clone();
        }
        if matches!(this_arg, JsValue::Undefined | JsValue::Null) {
            return self.global_object.clone();
        }
        this_arg
    }

    /// Call a value as a function.
    pub(crate) fn call_value(
        &mut self,
        func: JsValue,
        this_arg: JsValue,
        args: Vec<JsValue>,
    ) -> FlowResult<JsValue> {
        self.enter_call()?;
        let result = self.call_value_inner(func, this_arg, args);
        self.leave_call();
        result
    }

    fn call_value_inner(
        &mut self,
        func: JsValue,
        this_arg: JsValue,
        args: Vec<JsValue>,
    ) -> FlowResult<JsValue> {
        let Some(obj) = func.as_object().cloned() else {
            return Err(type_error(format!("{} is not a function", func.type_of())));
        };
        if let Some(slot) = obj.proxy() {
            let trap_args = vec![
                slot.target.clone(),
                this_arg.clone(),
                self.create_array(args.clone()),
            ];
            if let Some(result) = self.call_trap(&slot.handler, "apply", trap_args)? {
                return Ok(result);
            }
            return self.call_value(slot.target.clone(), this_arg, args);
        }
        match obj.callable() {
            Some(CallableData::Native(index)) => {
                let native = self.native_fns.get(index).cloned().ok_or_else(|| {
                    FlowError::Engine(VortexError::Internal(format!(
                        "native function #{index} is not registered"
                    )))
                })?;
                native(self, this_arg, args, false)
            }
            Some(CallableData::User(uf)) => {
                if uf.is_async {
                    return self.call_async_user(uf, this_arg, args);
                }
                self.execute_user_function(uf, this_arg, args)
            }
            Some(CallableData::Bound {
                target,
                this_arg: bound_this,
                args: bound_args,
            }) => {
                let mut combined = bound_args;
                combined.extend(args);
                self.call_value(target, bound_this, combined)
            }
            Some(CallableData::Class(data)) => Err(type_error(format!(
                "Class constructor {} cannot be invoked without 'new'",
                data.name
            ))),
            None => Err(type_error(format!("{} is not a function", func.type_of()))),
        }
    }

    /// Construct with `new`.
    pub(crate) fn construct_value(
        &mut self,
        callee: JsValue,
        args: Vec<JsValue>,
    ) -> FlowResult<JsValue> {
        self.enter_call()?;
        let result = self.construct_value_inner(callee, args);
        self.leave_call();
        result
    }

    fn construct_value_inner(
        &mut self,
        callee: JsValue,
        args: Vec<JsValue>,
    ) -> FlowResult<JsValue> {
        let Some(obj) = callee.as_object().cloned() else {
            return Err(type_error(format!(
                "{} is not a constructor",
                callee.type_of()
            )));
        };
        if let Some(slot) = obj.proxy() {
            let trap_args = vec![
                slot.target.clone(),
                self.create_array(args.clone()),
                callee.clone(),
            ];
            if let Some(result) = self.call_trap(&slot.handler, "construct", trap_args)? {
                return Ok(result);
            }
            return self.construct_value(slot.target.clone(), args);
        }
        match obj.callable() {
            Some(CallableData::Native(index)) => {
                let prototype = match obj.get_own("prototype") {
                    Some(proto) if proto.is_object() => proto,
                    _ => self.object_prototype.clone(),
                };
                let instance = self.create_object(obj.class(), Some(prototype));
                let native = self.native_fns.get(index).cloned().ok_or_else(|| {
                    FlowError::Engine(VortexError::Internal(format!(
                        "native function #{index} is not registered"
                    )))
                })?;
                let result = native(self, instance.clone(), args, true)?;
                if result.is_object() {
                    Ok(result)
                } else {
                    Ok(instance)
                }
            }
            Some(CallableData::User(uf)) => {
                if uf.is_arrow || uf.is_async {
                    return Err(type_error(format!(
                        "{} is not a constructor",
                        uf.name.clone().unwrap_or_default()
                    )));
                }
                let prototype = match obj.get_own("prototype") {
                    Some(proto) if proto.is_object() => proto,
                    _ => self.object_prototype.clone(),
                };
                let instance = self.create_object("Object", Some(prototype));
                let result = self.execute_user_function(uf, instance.clone(), args)?;
                if result.is_object() {
                    Ok(result)
                } else {
                    Ok(instance)
                }
            }
            Some(CallableData::Bound {
                target,
                args: bound_args,
                ..
            }) => {
                let mut combined = bound_args;
                combined.extend(args);
                self.construct_value(target, combined)
            }
            Some(CallableData::Class(data)) => self.construct_class(data, args, None),
            None => Err(type_error(format!(
                "{} is not a constructor",
                callee.type_of()
            ))),
        }
    }

    /// Construct a superclass with an already-allocated `this`
    /// (the `super(...)` call in a derived constructor).
    fn construct_with_this(
        &mut self,
        ctor: &JsValue,
        instance: JsValue,
        args: Vec<JsValue>,
    ) -> FlowResult<JsValue> {
        let Some(obj) = ctor.as_object().cloned() else {
            return Err(type_error(format!(
                "{} is not a constructor",
                ctor.type_of()
            )));
        };
        if let Some(slot) = obj.proxy() {
            let trap_args = vec![
                slot.target.clone(),
                self.create_array(args.clone()),
                ctor.clone(),
            ];
            if let Some(result) = self.call_trap(&slot.handler, "construct", trap_args)? {
                return Ok(result);
            }
            return self.construct_with_this(&slot.target, instance, args);
        }
        match obj.callable() {
            Some(CallableData::Native(index)) => {
                let native = self.native_fns.get(index).cloned().ok_or_else(|| {
                    FlowError::Engine(VortexError::Internal(format!(
                        "native function #{index} is not registered"
                    )))
                })?;
                let result = native(self, instance.clone(), args, true)?;
                if result.is_object() {
                    Ok(result)
                } else {
                    Ok(instance)
                }
            }
            Some(CallableData::User(uf)) => {
                if uf.is_arrow || uf.is_async {
                    return Err(type_error("super constructor is not a constructor"));
                }
                let result = self.execute_user_function(uf, instance.clone(), args)?;
                if result.is_object() {
                    Ok(result)
                } else {
                    Ok(instance)
                }
            }
            Some(CallableData::Bound {
                target,
                args: bound_args,
                ..
            }) => {
                let mut combined = bound_args;
                combined.extend(args);
                self.construct_with_this(&target, instance, combined)
            }
            Some(CallableData::Class(data)) => self.construct_class(data, args, Some(instance)),
            None => Err(type_error("super constructor is not a constructor")),
        }
    }

    /// Class construction. `existing` is the pre-allocated `this`
    /// when a derived constructor calls `super(...)`.
    fn construct_class(
        &mut self,
        data: crate::value::object::ClassData,
        args: Vec<JsValue>,
        existing: Option<JsValue>,
    ) -> FlowResult<JsValue> {
        let instance = match &existing {
            Some(instance) => instance.clone(),
            None => self.create_object("Object", Some(data.prototype.clone())),
        };
        let is_derived = data.super_class.is_some();
        match &data.constructor {
            Some(ctor) => {
                let ctor_uf = (**ctor).clone();
                if is_derived {
                    // Explicit derived constructor (also reached
                    // through a subclass `super(...)` call):
                    // fields are initialised by the `super(...)`
                    // handling inside the body.
                    let (result, super_called, bound_this) = self.run_user_function_full(
                        ctor_uf,
                        instance.clone(),
                        args,
                        &data.fields,
                        Some(data.env.clone()),
                    )?;
                    if result.is_object() {
                        return Ok(result);
                    }
                    if !super_called {
                        return Err(reference_error(
                            "this is not defined in a derived constructor \
                             before super() is called",
                        ));
                    }
                    // Yield the `this` `super(...)` rebound
                    // to (for example the `ArrayCreate` result
                    // of an `Array` subclass), not the
                    // preallocated instance handle.
                    Ok(bound_this.unwrap_or(instance))
                } else {
                    self.init_class_fields(&data.fields, &instance, &ctor_uf.env)?;
                    let result =
                        self.execute_user_function(ctor_uf.clone(), instance.clone(), args)?;
                    if result.is_object() {
                        Ok(result)
                    } else {
                        Ok(instance)
                    }
                }
            }
            None => {
                if let Some(super_class) = &data.super_class {
                    let super_class = super_class.clone();
                    let result = self.construct_with_this(&super_class, instance.clone(), args)?;
                    let this_value = if result.is_object() {
                        result
                    } else {
                        instance.clone()
                    };
                    self.init_class_fields(&data.fields, &this_value, &data.env)?;
                    Ok(this_value)
                } else {
                    self.init_class_fields(&data.fields, &instance, &data.env)?;
                    Ok(instance)
                }
            }
        }
    }

    /// Initialise instance fields on `this_value`.
    fn init_class_fields(
        &mut self,
        fields: &[ResolvedField],
        this_value: &JsValue,
        env: &Environment,
    ) -> FlowResult<()> {
        if fields.is_empty() {
            return Ok(());
        }
        let snapshot = self.snapshot_exec();
        self.env = env.clone();
        self.this = this_value.clone();
        let mut result = Ok(());
        let Some(target) = this_value.as_object().cloned() else {
            self.restore_exec(snapshot);
            return Err(type_error("class field initialisation requires an object"));
        };
        for field in fields {
            let value = match &field.init {
                Some(init) => match self.eval_expr(init) {
                    Ok(value) => value,
                    Err(error) => {
                        result = Err(error);
                        break;
                    }
                },
                None => JsValue::Undefined,
            };
            // Fields use define semantics, not assignment.
            if !target.is_extensible() && !target.has_own_key(&field.key) {
                result = Err(type_error(format!(
                    "Cannot define property {}",
                    field.key.label()
                )));
                break;
            }
            target.define_descriptor_key(&field.key, PropDesc::data_attrs(value, true, true, true));
        }
        self.restore_exec(snapshot);
        result
    }

    /// Execute a user function and return its return value.
    fn execute_user_function(
        &mut self,
        uf: UserFunction,
        this_arg: JsValue,
        args: Vec<JsValue>,
    ) -> FlowResult<JsValue> {
        let (value, ..) = self.run_user_function_full(uf.clone(), this_arg, args, &[], None)?;
        Ok(value)
    }

    /// Attempt bytecode execution of a block body. Returns
    /// `None` when the unit is ineligible or the compiler
    /// rejects it (caller falls back to the tree-walker);
    /// `Some` carries the VM's own result or runtime error —
    /// runtime errors never fall back.
    fn try_vm_function(
        &mut self,
        uf: &UserFunction,
        _stmts: &[Stmt],
        fields_empty: bool,
    ) -> Option<FlowResult<JsValue>> {
        if self.exec_mode == ExecMode::TreeOnly || uf.is_async || !fields_empty {
            return None;
        }
        let compiled = uf.compiled.clone()?;
        Some(crate::vm::stack_vm::execute(
            self,
            &compiled,
            crate::vm::stack_vm::FrameMode::Function,
        ))
    }

    /// Execute a user function body, also reporting whether a
    /// derived constructor called `super(...)` and the `this`
    /// value that call rebound to, if any.
    fn run_user_function_full(
        &mut self,
        uf: UserFunction,
        this_arg: JsValue,
        args: Vec<JsValue>,
        class_fields: &[ResolvedField],
        class_env: Option<Environment>,
    ) -> FlowResult<(JsValue, bool, Option<JsValue>)> {
        let this_value = self.resolve_this(&uf, this_arg);
        let snapshot = self.snapshot_exec();
        self.await_ctx = None;
        let env = uf.env.child(true);
        self.env = env.clone();
        self.this = this_value;
        let frame = EvalFrame {
            home_object: uf.home_object.clone(),
            super_class: uf.super_class.clone(),
            super_called: false,
            bound_this: None,
            class_fields: class_fields.to_vec(),
            class_env: class_env.clone().or_else(|| {
                if class_fields.is_empty() {
                    None
                } else {
                    Some(uf.env.clone())
                }
            }),
            fields_initialized: false,
        };
        self.frames.push(frame);
        let result = self.bind_parameters(&uf, &env, &args);
        let result = result.and_then(|()| match &uf.body {
            UserBody::Expr(expr) => self.eval_expr(expr).map(Flow::Return),
            UserBody::Block(stmts) => {
                self.hoist_vars(stmts, &env);
                match self.try_vm_function(&uf, stmts, class_fields.is_empty()) {
                    Some(vm_result) => vm_result.map(Flow::Return),
                    None => self.exec_stmts(stmts),
                }
            }
        });
        let frame = self.frames.pop().unwrap_or_default();
        let super_called = frame.super_called;
        let bound_this = frame.bound_this.clone();
        self.restore_exec(snapshot);
        match result {
            // Only an explicit `return` (or an arrow expression
            // body, mapped to `Flow::Return` above) produces a
            // function result. A block body that falls off the
            // end returns `undefined`, never the completion
            // value of its last statement.
            Ok(Flow::Return(value)) => Ok((value, super_called, bound_this)),
            Ok(_) => Ok((JsValue::Undefined, super_called, bound_this)),
            Err(error) => Err(error),
        }
    }

    /// Bind parameters (including defaults and rest) and the
    /// `arguments` object into a fresh function environment.
    fn bind_parameters(
        &mut self,
        uf: &UserFunction,
        env: &Environment,
        args: &[JsValue],
    ) -> FlowResult<()> {
        let saved_env = self.env.clone();
        self.env = env.clone();
        let mut result = Ok(());
        for (index, param) in uf.params.iter().enumerate() {
            if let BindingPattern::Rest(inner) = &param.pattern {
                let rest_values: Vec<JsValue> = args.iter().skip(index).cloned().collect();
                let rest_array = self.create_array(rest_values);
                if let Err(error) = self.bind_pattern(inner, rest_array, env, true, true) {
                    result = Err(error);
                }
                break;
            }
            let mut value = args.get(index).cloned().unwrap_or(JsValue::Undefined);
            if matches!(value, JsValue::Undefined) {
                if let Some(default) = &param.default {
                    match self.eval_expr(default) {
                        Ok(default_value) => value = default_value,
                        Err(error) => {
                            result = Err(error);
                            break;
                        }
                    }
                }
            }
            if let Err(error) = self.bind_pattern(&param.pattern, value, env, true, true) {
                result = Err(error);
                break;
            }
        }
        if result.is_ok() && !uf.is_arrow {
            let arguments = self.create_array(args.to_vec());
            env.define("arguments", arguments);
        }
        self.env = saved_env;
        result
    }

    /// Bind a pattern (identifier, array, object, rest) to a
    /// value in `env`. `is_var` selects function-scope definition.
    fn bind_pattern(
        &mut self,
        pattern: &BindingPattern,
        value: JsValue,
        env: &Environment,
        mutable: bool,
        is_var: bool,
    ) -> FlowResult<()> {
        match pattern {
            BindingPattern::Identifier(name) => {
                if is_var {
                    env.define_var(name, value.clone());
                    if env.var_scope_env().same(&self.global_env) {
                        self.mirror_global(name, &value);
                    }
                } else {
                    env.define_binding(name, value, mutable);
                }
                Ok(())
            }
            BindingPattern::Rest(inner) => self.bind_pattern(inner, value, env, mutable, is_var),
            BindingPattern::Array(elements) => {
                let values = self.iterable_values(&value)?;
                for (index, element) in elements.iter().enumerate() {
                    if let Some(element_entry) = element {
                        let element_pattern = &element_entry.pattern;
                        if matches!(element_pattern, BindingPattern::Rest(_)) {
                            let rest: Vec<JsValue> = values.iter().skip(index).cloned().collect();
                            let rest_array = self.create_array(rest);
                            self.bind_pattern(element_pattern, rest_array, env, mutable, is_var)?;
                        } else {
                            let mut item = values.get(index).cloned().unwrap_or(JsValue::Undefined);
                            if matches!(item, JsValue::Undefined) {
                                if let Some(default) = &element_entry.default {
                                    let saved = self.env.clone();
                                    self.env = env.clone();
                                    let default_result = self.eval_expr(default);
                                    self.env = saved;
                                    item = default_result?;
                                }
                            }
                            self.bind_pattern(element_pattern, item, env, mutable, is_var)?;
                        }
                    }
                }
                Ok(())
            }
            BindingPattern::Object(properties) => {
                if matches!(value, JsValue::Undefined | JsValue::Null) {
                    return Err(type_error(format!(
                        "Cannot destructure {} as it is {}.",
                        value.type_of(),
                        if matches!(value, JsValue::Null) {
                            "null"
                        } else {
                            "undefined"
                        }
                    )));
                }
                for property in properties {
                    let key = self.resolve_static_key(&property.key, env)?;
                    let mut item = self.get_property_key(&value, &key)?;
                    if matches!(item, JsValue::Undefined) {
                        if let Some(default) = &property.default {
                            let saved = self.env.clone();
                            self.env = env.clone();
                            let default_result = self.eval_expr(default);
                            self.env = saved;
                            item = default_result?;
                        }
                    }
                    if matches!(property.pattern, BindingPattern::Rest(_)) {
                        // Object rest: remaining enumerable own
                        // properties (string and symbol) not named
                        // by other entries.
                        let mut named: Vec<PropKey> = Vec::new();
                        for other in properties {
                            if matches!(other.pattern, BindingPattern::Rest(_)) {
                                continue;
                            }
                            if let Ok(key) = self.resolve_static_key(&other.key, env) {
                                named.push(key);
                            } else {
                                break;
                            }
                        }
                        let rest_obj =
                            self.create_object("Object", Some(self.object_prototype.clone()));
                        for key in self.enumerable_own_keys_all(&value)? {
                            if named.contains(&key) {
                                continue;
                            }
                            let item = self.get_property_key(&value, &key)?;
                            if let Some(rest_target) = rest_obj.as_object().cloned() {
                                rest_target.define_descriptor_key(
                                    &key,
                                    PropDesc::data_attrs(item, true, true, true),
                                );
                            }
                        }
                        self.bind_pattern(&property.pattern, rest_obj, env, mutable, is_var)?;
                    } else {
                        self.bind_pattern(&property.pattern, item, env, mutable, is_var)?;
                    }
                }
                Ok(())
            }
        }
    }

    /// Resolve a static/computed property key to its
    /// string-or-symbol form.
    fn resolve_static_key(&mut self, key: &PropertyKey, env: &Environment) -> FlowResult<PropKey> {
        match key {
            PropertyKey::Ident(name) | PropertyKey::String(name) => Ok(PropKey::Str(name.clone())),
            PropertyKey::Number(n) => Ok(PropKey::Str(Self::format_number(*n))),
            PropertyKey::Computed(expr) => {
                let saved = self.env.clone();
                self.env = env.clone();
                let result = self.eval_expr(expr);
                self.env = saved;
                let value = result?;
                self.to_property_key(&value)
            }
        }
    }

    /// Define `undefined` for every `var` name in a statement
    /// list (without descending into nested functions/classes).
    fn hoist_vars(&self, stmts: &[Stmt], env: &Environment) {
        let mut names = Vec::new();
        for stmt in stmts {
            collect_var_names_stmt(stmt, &mut names);
        }
        for name in names {
            if !env.has_own_local(&name) {
                env.define_var(&name, JsValue::Undefined);
            }
        }
    }

    /// Hoist function declarations of one statement list into
    /// `env` (all function declarations land before any statement
    /// of the list executes).
    fn hoist_functions(&self, stmts: &[Stmt], env: &Environment) {
        for stmt in stmts {
            if let StmtKind::FunctionDecl {
                name,
                params,
                body,
                is_async,
                ..
            } = &stmt.kind
            {
                let uf = UserFunction {
                    name: Some(name.clone()),
                    params: params.clone(),
                    body: UserBody::Block(body.clone()),
                    env: env.clone(),
                    is_async: *is_async,
                    is_arrow: false,
                    captured_this: JsValue::Undefined,
                    home_object: None,
                    super_class: None,
                    self_name: false,
                    compiled: None,
                };
                let value = self.make_function_value(uf, true);
                env.define(name, value);
            }
        }
    }

    /// Drain queued microtasks; a throwing job is recorded and
    /// draining continues with the remaining jobs, surfacing the
    /// first error afterwards.
    pub(crate) fn drain_microtasks(&mut self) -> Result<(), VortexError> {
        let mut first_error: Option<VortexError> = None;
        let mut steps = 0usize;
        while let Some(job) = self.microtasks.pop_front() {
            steps += 1;
            if steps > MAX_MICROTASKS_PER_DRAIN {
                return Err(VortexError::RangeError(
                    "microtask queue limit exceeded".to_string(),
                ));
            }
            let result = self.run_job(job);
            if let Err(error) = result {
                if first_error.is_none() {
                    first_error = Some(self.flow_to_engine_error(error));
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn run_job(&mut self, job: Job) -> FlowResult<()> {
        match job {
            Job::Call { func, this, args } => {
                self.call_value(func, this, args)?;
                Ok(())
            }
            Job::PromiseReaction {
                reaction,
                fulfilled,
                value,
            } => {
                let PromiseReaction::Standard {
                    on_fulfilled,
                    on_rejected,
                    resolve,
                    reject,
                } = reaction
                else {
                    return Ok(());
                };
                let handler = if fulfilled { on_fulfilled } else { on_rejected };
                match handler {
                    Some(handler) if self.is_callable(&handler) => {
                        match self.call_value(handler, JsValue::Undefined, vec![value]) {
                            Ok(result) => {
                                self.call_value(resolve, JsValue::Undefined, vec![result])?;
                            }
                            Err(error) => {
                                let reason = self.thrown_value(&error);
                                self.call_value(reject, JsValue::Undefined, vec![reason])?;
                            }
                        }
                    }
                    _ => {
                        let settle_fn = if fulfilled { &resolve } else { &reject };
                        self.call_value(settle_fn.clone(), JsValue::Undefined, vec![value])?;
                    }
                }
                Ok(())
            }
            Job::AsyncResume(state) => {
                self.drive_async(state);
                Ok(())
            }
        }
    }

    /// The values of an iterable (arrays and strings) or an
    /// array-like object with a numeric length.
    pub(crate) fn iterable_values(&mut self, value: &JsValue) -> FlowResult<Vec<JsValue>> {
        self.iterable_or_array_like(value)
    }

    fn iterable_or_array_like(&mut self, value: &JsValue) -> FlowResult<Vec<JsValue>> {
        match value {
            JsValue::String(text) => Ok(text
                .chars()
                .map(|c| JsValue::String(c.to_string()))
                .collect()),
            JsValue::Object(_) | JsValue::Function(_) => {
                if !self.is_array_value(value) {
                    // Plain objects are not iterable in this
                    // engine (no iterator protocol surface).
                    let shown = value.to_string();
                    return Err(type_error(format!("{shown} is not iterable")));
                }
                let length_value = self.get_property(value, "length")?;
                let length_number = self.to_number_value(&length_value)?;
                let len = length_to_usize(length_number)?;
                let mut values = Vec::with_capacity(len);
                for index in 0..len {
                    values.push(self.get_property(value, &index.to_string())?);
                }
                Ok(values)
            }
            _ => Err(type_error(format!("{} is not iterable", value.type_of()))),
        }
    }

    /// Evaluate `await` semantics for an already-evaluated value
    /// (used by `for await...of`): suspends in an async context,
    /// or errors outside one.
    pub(crate) fn await_value(&mut self, value: JsValue) -> FlowResult<JsValue> {
        let Some(ctx) = self.await_ctx.clone() else {
            return Err(syntax_error("await is only valid in async functions"));
        };
        let mut ctx = ctx.borrow_mut();
        let index = ctx.next;
        ctx.next += 1;
        if let Some((throw_index, reason)) = &ctx.throw_at {
            if *throw_index == index {
                let reason = reason.clone();
                return Err(FlowError::Throw(reason));
            }
        }
        if let Some(Some(memo)) = ctx.memo.get(index) {
            return Ok(memo.clone());
        }
        Err(FlowError::Suspend {
            index,
            awaited: value,
        })
    }
}

impl Interpreter {
    /// Invoke an async user function: returns a pending Promise
    /// immediately, executing the body synchronously until the
    /// first suspension at an `await` (or completion).
    fn call_async_user(
        &mut self,
        uf: UserFunction,
        this_arg: JsValue,
        args: Vec<JsValue>,
    ) -> FlowResult<JsValue> {
        let promise = builtins::promise::create_promise(self);
        let (resolve, reject) = builtins::promise::make_resolving_functions(self, &promise);
        let this_value = self.resolve_this(&uf, this_arg);
        let env = uf.env.child(true);
        let state = Rc::new(RefCell::new(AsyncState {
            func: uf,
            this_value,
            resolve,
            reject,
            env: env.clone(),
            stmt_index: 0,
            memo: Vec::new(),
            throw_at: None,
            pending: None,
            await_index: 0,
            started: false,
        }));
        // Bind parameters into the persistent function env.
        let bind_result = {
            let (state_func, state_env) = {
                let borrowed = state.borrow();
                (borrowed.func.clone(), borrowed.env.clone())
            };
            let snapshot = self.snapshot_exec();
            self.env = env.clone();
            self.this = state.borrow().this_value.clone();
            let saved_ctx = self.await_ctx.take();
            let result = self.bind_parameters(&state_func, &state_env, &args);
            self.await_ctx = saved_ctx;
            self.restore_exec(snapshot);
            result
        };
        if let Err(error) = bind_result {
            let reason = self.thrown_value(&error);
            builtins::promise::reject_promise(self, &promise, &reason);
            return Ok(promise);
        }
        self.drive_async(state);
        Ok(promise)
    }

    /// Drive an async invocation until it suspends or settles.
    /// All script-level errors settle the promise as rejected;
    /// this never propagates a script error to the caller.
    pub(crate) fn drive_async(&mut self, state: Rc<RefCell<AsyncState>>) {
        let snapshot = self.snapshot_exec();
        let result = self.drive_async_inner(state.clone());
        match result {
            Ok(()) => {}
            Err(error) => {
                let reject = state.borrow().reject.clone();
                let reason = self.thrown_value(&error);
                if let Err(settle_error) = self.call_value(reject, JsValue::Undefined, vec![reason])
                {
                    log::error!(
                        "failed to reject async promise after driver error: {settle_error:?}"
                    );
                }
            }
        }
        self.restore_exec(snapshot);
    }

    fn drive_async_inner(&mut self, state: Rc<RefCell<AsyncState>>) -> FlowResult<()> {
        let (func, env, this_value, resolve, reject, started) = {
            let borrowed = state.borrow();
            (
                borrowed.func.clone(),
                borrowed.env.clone(),
                borrowed.this_value.clone(),
                borrowed.resolve.clone(),
                borrowed.reject.clone(),
                borrowed.started,
            )
        };
        self.env = env.clone();
        self.this = this_value.clone();
        self.frames.push(EvalFrame {
            home_object: func.home_object.clone(),
            super_class: func.super_class.clone(),
            super_called: false,
            bound_this: None,
            class_fields: Vec::new(),
            class_env: None,
            fields_initialized: false,
        });

        enum Outcome {
            Settled,
            Suspended,
        }

        let outcome: FlowResult<Outcome> = (|| {
            if !started {
                if let UserBody::Block(stmts) = &func.body {
                    self.hoist_vars(stmts, &env);
                    self.hoist_functions(stmts, &env);
                }
                state.borrow_mut().started = true;
            }
            // Apply a pending await outcome, if this drive is a
            // resumption.
            let (mut memo, mut throw_at, start_index) = {
                let mut borrowed = state.borrow_mut();
                let mut memo = std::mem::take(&mut borrowed.memo);
                let mut throw_at = borrowed.throw_at.take();
                if let Some((index, outcome)) = borrowed.pending.take() {
                    if memo.len() <= index {
                        memo.resize_with(index + 1, || None);
                    }
                    match outcome {
                        Ok(value) => {
                            memo[index] = Some(value);
                            if throw_at.as_ref().map(|(i, _)| *i == index).unwrap_or(false) {
                                throw_at = None;
                            }
                        }
                        Err(reason) => {
                            throw_at = Some((index, reason));
                        }
                    }
                }
                (memo, throw_at, borrowed.stmt_index)
            };

            match &func.body {
                UserBody::Expr(expr) => {
                    let ctx = Rc::new(RefCell::new(AwaitCtx {
                        next: 0,
                        memo: memo.clone(),
                        throw_at: throw_at.clone(),
                    }));
                    self.await_ctx = Some(ctx.clone());
                    match self.eval_expr(expr) {
                        Ok(value) => {
                            self.call_value(resolve.clone(), JsValue::Undefined, vec![value])?;
                            Ok(Outcome::Settled)
                        }
                        Err(FlowError::Suspend { index, awaited }) => {
                            let (memo_now, throw_now) = {
                                let ctx = ctx.borrow();
                                (ctx.memo.clone(), ctx.throw_at.clone())
                            };
                            {
                                let mut borrowed = state.borrow_mut();
                                borrowed.memo = memo_now;
                                borrowed.throw_at = throw_now;
                            }
                            self.register_await_continuation(&state, index, awaited);
                            Ok(Outcome::Suspended)
                        }
                        Err(error) => {
                            let reason = self.thrown_value(&error);
                            self.call_value(reject.clone(), JsValue::Undefined, vec![reason])?;
                            Ok(Outcome::Settled)
                        }
                    }
                }
                UserBody::Block(stmts) => {
                    let stmts = stmts.clone();
                    let mut index = start_index;
                    loop {
                        if index >= stmts.len() {
                            self.call_value(
                                resolve.clone(),
                                JsValue::Undefined,
                                vec![JsValue::Undefined],
                            )?;
                            return Ok(Outcome::Settled);
                        }
                        let ctx = Rc::new(RefCell::new(AwaitCtx {
                            next: 0,
                            memo: memo.clone(),
                            throw_at: throw_at.clone(),
                        }));
                        self.await_ctx = Some(ctx.clone());
                        let stmt = stmts[index].clone();
                        match self.exec_stmt(&stmt) {
                            Ok(Flow::Normal(_)) => {
                                index += 1;
                                memo = Vec::new();
                                throw_at = None;
                                state.borrow_mut().stmt_index = index;
                                state.borrow_mut().memo = Vec::new();
                                state.borrow_mut().throw_at = None;
                            }
                            Ok(Flow::Return(value)) => {
                                self.call_value(resolve.clone(), JsValue::Undefined, vec![value])?;
                                return Ok(Outcome::Settled);
                            }
                            Ok(Flow::Break(_) | Flow::Continue(_)) => {
                                let reason = self.make_error(
                                    "SyntaxError",
                                    "illegal break or continue outside a loop".to_string(),
                                );
                                self.call_value(reject.clone(), JsValue::Undefined, vec![reason])?;
                                return Ok(Outcome::Settled);
                            }
                            Err(FlowError::Suspend {
                                index: await_index,
                                awaited,
                            }) => {
                                let (memo_now, throw_now) = {
                                    let ctx = ctx.borrow();
                                    (ctx.memo.clone(), ctx.throw_at.clone())
                                };
                                {
                                    let mut borrowed = state.borrow_mut();
                                    borrowed.memo = memo_now;
                                    borrowed.throw_at = throw_now;
                                    borrowed.stmt_index = index;
                                }
                                self.register_await_continuation(&state, await_index, awaited);
                                return Ok(Outcome::Suspended);
                            }
                            Err(error) => {
                                let reason = self.thrown_value(&error);
                                self.call_value(reject.clone(), JsValue::Undefined, vec![reason])?;
                                return Ok(Outcome::Settled);
                            }
                        }
                    }
                }
            }
        })();

        self.await_ctx = None;
        self.frames.pop();
        outcome.map(|_| ())
    }

    /// Park an async invocation on the awaited value: settled
    /// promises and plain values resume in one microtask hop;
    /// pending promises resume through a reaction when they settle.
    fn register_await_continuation(
        &mut self,
        state: &Rc<RefCell<AsyncState>>,
        await_index: usize,
        awaited: JsValue,
    ) {
        match builtins::promise::settled_promise_value(&awaited) {
            Some((true, value)) => {
                state.borrow_mut().pending = Some((await_index, Ok(value)));
                self.enqueue_job(Job::AsyncResume(state.clone()));
            }
            Some((false, reason)) => {
                state.borrow_mut().pending = Some((await_index, Err(reason)));
                self.enqueue_job(Job::AsyncResume(state.clone()));
            }
            None => {
                if builtins::promise::is_promise(&awaited) {
                    state.borrow_mut().await_index = await_index;
                    if let Some(obj) = awaited.as_object().cloned() {
                        // The promise may be a Proxy; reactions
                        // attach to the owning promise object.
                        let owner = builtins::promise::promise_owner(&obj);
                        if let Some(owner) = owner {
                            owner.with_promise(|state_inner| {
                                state_inner
                                    .reactions
                                    .push(PromiseReaction::AsyncResume(state.clone()));
                            });
                            return;
                        }
                    }
                    // Fall through to a thenable await: treat a
                    // pending thenable like a settled-after-call
                    // value by attaching resume callbacks.
                    self.attach_thenable_resume(state, await_index, awaited);
                } else {
                    state.borrow_mut().pending = Some((await_index, Ok(awaited)));
                    self.enqueue_job(Job::AsyncResume(state.clone()));
                }
            }
        }
    }

    fn attach_thenable_resume(
        &mut self,
        state: &Rc<RefCell<AsyncState>>,
        await_index: usize,
        awaited: JsValue,
    ) {
        // Wrap the awaited value in one of our Promises, which
        // assimilates thenables, then park on that promise.
        let wrapped = builtins::promise::wrap_as_promise(self, &awaited);
        match builtins::promise::settled_promise_value(&wrapped) {
            Some((true, value)) => {
                state.borrow_mut().pending = Some((await_index, Ok(value)));
                self.enqueue_job(Job::AsyncResume(state.clone()));
            }
            Some((false, reason)) => {
                state.borrow_mut().pending = Some((await_index, Err(reason)));
                self.enqueue_job(Job::AsyncResume(state.clone()));
            }
            None => {
                state.borrow_mut().await_index = await_index;
                if let Some(obj) = wrapped.as_object().cloned() {
                    if let Some(owner) = builtins::promise::promise_owner(&obj) {
                        owner.with_promise(|state_inner| {
                            state_inner
                                .reactions
                                .push(PromiseReaction::AsyncResume(state.clone()));
                        });
                    }
                }
            }
        }
    }
}

/// Free helpers shared by the interpreter and builtins.
pub(crate) fn length_to_usize(length: f64) -> FlowResult<usize> {
    if !length.is_finite() || length < 0.0 {
        return Ok(0);
    }
    let truncated = length.trunc();
    if truncated > 1_000_000.0 {
        return Err(FlowError::Engine(VortexError::RangeError(
            "array length is too large".to_string(),
        )));
    }
    Ok(truncated as usize)
}

/// Collect `var` names declared anywhere in a statement,
/// without descending into nested function or class bodies.
fn collect_var_names_stmt(stmt: &Stmt, out: &mut Vec<String>) {
    match &stmt.kind {
        StmtKind::Var { declarations } => {
            for declaration in declarations {
                collect_pattern_names(&declaration.pattern, out);
            }
        }
        StmtKind::Block(stmts) => {
            for inner in stmts {
                collect_var_names_stmt(inner, out);
            }
        }
        StmtKind::If {
            consequent,
            alternate,
            ..
        } => {
            collect_var_names_stmt(consequent, out);
            if let Some(alternate) = alternate {
                collect_var_names_stmt(alternate, out);
            }
        }
        StmtKind::While { body, .. }
        | StmtKind::DoWhile { body, .. }
        | StmtKind::Labelled { body, .. } => {
            collect_var_names_stmt(body, out);
        }
        StmtKind::For { init, body, .. } => {
            if let Some(ForInit::Var(declarations)) = init {
                for declaration in declarations {
                    collect_pattern_names(&declaration.pattern, out);
                }
            }
            collect_var_names_stmt(body, out);
        }
        StmtKind::ForOf { left, body, .. } | StmtKind::ForIn { left, body, .. } => {
            if let ForInit::Var(declarations) = left {
                for declaration in declarations {
                    collect_pattern_names(&declaration.pattern, out);
                }
            }
            collect_var_names_stmt(body, out);
        }
        StmtKind::Try {
            block,
            handler,
            finalizer,
        } => {
            for inner in block {
                collect_var_names_stmt(inner, out);
            }
            if let Some(handler) = handler {
                for inner in &handler.body {
                    collect_var_names_stmt(inner, out);
                }
            }
            if let Some(finalizer) = finalizer {
                for inner in finalizer {
                    collect_var_names_stmt(inner, out);
                }
            }
        }
        StmtKind::Switch { cases, .. } => {
            for case in cases {
                for inner in &case.consequent {
                    collect_var_names_stmt(inner, out);
                }
            }
        }
        _ => {}
    }
}

/// Declaration kind for binding creation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeclKind {
    Var,
    Let,
    Const,
}

impl Interpreter {
    /// Execute a statement list in the current environment,
    /// hoisting its function declarations first.
    pub(crate) fn exec_stmts(&mut self, stmts: &[Stmt]) -> FlowResult<Flow> {
        let env = self.env.clone();
        self.hoist_functions(stmts, &env);
        let mut last = JsValue::Undefined;
        for stmt in stmts {
            let flow = self.exec_stmt(stmt)?;
            last = flow.value();
            if !flow.is_normal() {
                return Ok(flow);
            }
        }
        Ok(Flow::Normal(last))
    }

    fn exec_in_env(&mut self, stmts: &[Stmt], env: Environment) -> FlowResult<Flow> {
        let saved = self.env.clone();
        self.env = env;
        let result = self.exec_stmts(stmts);
        self.env = saved;
        result
    }

    fn exec_declarations(
        &mut self,
        declarations: &[crate::ast::stmt::VarDeclarator],
        kind: DeclKind,
    ) -> FlowResult<()> {
        let env = self.env.clone();
        for declaration in declarations {
            let value = match &declaration.init {
                Some(init) => self.eval_expr(init)?,
                None => JsValue::Undefined,
            };
            self.bind_pattern(
                &declaration.pattern,
                value,
                &env,
                kind != DeclKind::Const,
                kind == DeclKind::Var,
            )?;
        }
        Ok(())
    }

    /// Execute one statement.
    pub(crate) fn exec_stmt(&mut self, stmt: &Stmt) -> FlowResult<Flow> {
        self.check_exec_budget()?;
        match &stmt.kind {
            StmtKind::Expr(expr) => Ok(Flow::Normal(self.eval_expr(expr)?)),
            StmtKind::Var { declarations } => {
                self.exec_declarations(declarations, DeclKind::Var)?;
                Ok(Flow::Normal(JsValue::Undefined))
            }
            StmtKind::Let { declarations } => {
                self.exec_declarations(declarations, DeclKind::Let)?;
                Ok(Flow::Normal(JsValue::Undefined))
            }
            StmtKind::Const { declarations } => {
                self.exec_declarations(declarations, DeclKind::Const)?;
                Ok(Flow::Normal(JsValue::Undefined))
            }
            StmtKind::If {
                test,
                consequent,
                alternate,
            } => {
                let condition = self.eval_expr(test)?;
                if condition.to_boolean() {
                    self.exec_stmt(consequent)
                } else if let Some(alternate) = alternate {
                    self.exec_stmt(alternate)
                } else {
                    Ok(Flow::Normal(JsValue::Undefined))
                }
            }
            StmtKind::Block(stmts) => {
                let env = self.env.child(false);
                self.exec_in_env(stmts, env)
            }
            StmtKind::While { test, body } => self.exec_while(test, body, None),
            StmtKind::DoWhile { body, test } => self.exec_do_while(body, test, None),
            StmtKind::For {
                init,
                test,
                update,
                body,
            } => self.exec_for_classic(init, test, update, body, None),
            StmtKind::ForOf {
                left,
                right,
                body,
                is_await,
            } => self.exec_for_in_of(left, right, body, *is_await, true, None),
            StmtKind::ForIn { left, right, body } => {
                self.exec_for_in_of(left, right, body, false, false, None)
            }
            StmtKind::Switch {
                discriminant,
                cases,
            } => self.exec_switch(discriminant, cases),
            StmtKind::Break { label } => Ok(Flow::Break(label.clone())),
            StmtKind::Continue { label } => Ok(Flow::Continue(label.clone())),
            StmtKind::Return { value } => {
                let value = match value {
                    Some(expr) => self.eval_expr(expr)?,
                    None => JsValue::Undefined,
                };
                Ok(Flow::Return(value))
            }
            StmtKind::Throw { value } => {
                let value = self.eval_expr(value)?;
                Err(FlowError::Throw(value))
            }
            StmtKind::Try {
                block,
                handler,
                finalizer,
            } => self.exec_try(block, handler, finalizer),
            StmtKind::Labelled { label, body } => match &body.kind {
                StmtKind::While { test, body: inner } => self.exec_while(test, inner, Some(label)),
                StmtKind::DoWhile { body: inner, test } => {
                    self.exec_do_while(inner, test, Some(label))
                }
                StmtKind::For {
                    init,
                    test,
                    update,
                    body: inner,
                } => self.exec_for_classic(init, test, update, inner, Some(label)),
                StmtKind::ForOf {
                    left,
                    right,
                    body: inner,
                    is_await,
                } => self.exec_for_in_of(left, right, inner, *is_await, true, Some(label)),
                StmtKind::ForIn {
                    left,
                    right,
                    body: inner,
                } => self.exec_for_in_of(left, right, inner, false, false, Some(label)),
                _ => {
                    let flow = self.exec_stmt(body)?;
                    match flow {
                        Flow::Break(Some(ref break_label)) if break_label == label => {
                            Ok(Flow::Normal(JsValue::Undefined))
                        }
                        other => Ok(other),
                    }
                }
            },
            StmtKind::FunctionDecl {
                name,
                params,
                body,
                is_async,
                ..
            } => {
                let uf = UserFunction {
                    name: Some(name.clone()),
                    params: params.clone(),
                    body: UserBody::Block(body.clone()),
                    env: self.env.clone(),
                    is_async: *is_async,
                    is_arrow: false,
                    captured_this: JsValue::Undefined,
                    home_object: None,
                    super_class: None,
                    self_name: false,
                    compiled: None,
                };
                let value = self.make_function_value(uf, true);
                self.env.define(name, value);
                if self.env.var_scope_env().same(&self.global_env) {
                    if let Some(value) = self.env.get(name) {
                        self.mirror_global(name, &value);
                    }
                }
                Ok(Flow::Normal(JsValue::Undefined))
            }
            StmtKind::ClassDecl {
                name,
                super_class,
                methods,
                fields,
            } => {
                let value = self.make_class_value(
                    Some(name.clone()),
                    super_class.as_ref(),
                    methods,
                    fields,
                )?;
                self.env.define(name, value);
                Ok(Flow::Normal(JsValue::Undefined))
            }
            StmtKind::Empty | StmtKind::Debugger => Ok(Flow::Normal(JsValue::Undefined)),
            StmtKind::Directive { .. } => Ok(Flow::Normal(JsValue::Undefined)),
            StmtKind::Import { .. } | StmtKind::Export { .. } => Err(FlowError::Engine(
                VortexError::Internal("module statements are not supported".to_string()),
            )),
        }
    }

    fn exec_try(
        &mut self,
        block: &[Stmt],
        handler: &Option<crate::ast::stmt::CatchClause>,
        finalizer: &Option<Vec<Stmt>>,
    ) -> FlowResult<Flow> {
        let block_env = self.env.child(false);
        let mut result = self.exec_in_env(block, block_env);
        if matches!(
            result,
            Err(FlowError::Suspend { .. } | FlowError::Engine(VortexError::Internal(_)))
        ) {
            // Suspension or fatal budget exhaustion unwinds past
            // catch/finally clauses without allowing scripts to trap it.
            return result;
        }
        if let Err(error) = &result {
            if let Some(catch) = handler {
                let thrown = self.thrown_value(error);
                let catch_env = self.env.child(false);
                result = self.exec_catch(catch, catch_env, thrown);
            }
        }
        if let Some(finalizer) = finalizer {
            let final_env = self.env.child(false);
            let final_result = self.exec_in_env(finalizer, final_env);
            return match final_result {
                Ok(Flow::Normal(_)) => result,
                Ok(other) => Ok(other),
                Err(error) => Err(error),
            };
        }
        result
    }

    fn exec_catch(
        &mut self,
        catch: &crate::ast::stmt::CatchClause,
        catch_env: Environment,
        thrown: JsValue,
    ) -> FlowResult<Flow> {
        if let Some(param) = &catch.param {
            let env = catch_env.clone();
            let saved = self.env.clone();
            self.env = catch_env.clone();
            let bind_result = self.bind_pattern(param, thrown, &env, true, false);
            self.env = saved;
            bind_result?;
        }
        self.exec_in_env(&catch.body, catch_env)
    }

    fn exec_switch(
        &mut self,
        discriminant: &Expr,
        cases: &[crate::ast::stmt::SwitchCase],
    ) -> FlowResult<Flow> {
        let value = self.eval_expr(discriminant)?;
        let block_env = self.env.child(false);
        let saved = self.env.clone();
        self.env = block_env.clone();
        let result = self.exec_switch_inner(&value, cases, &block_env);
        self.env = saved;
        result
    }

    fn exec_switch_inner(
        &mut self,
        discriminant: &JsValue,
        cases: &[crate::ast::stmt::SwitchCase],
        block_env: &Environment,
    ) -> FlowResult<Flow> {
        let mut start: Option<usize> = None;
        let mut default_index: Option<usize> = None;
        for (index, case) in cases.iter().enumerate() {
            match &case.test {
                Some(test) => {
                    let case_value = self.eval_expr(test)?;
                    if case_value.strict_eq(discriminant) {
                        start = Some(index);
                        // Later case tests are never evaluated
                        // once a case matches.
                        break;
                    }
                }
                None => {
                    if default_index.is_none() {
                        default_index = Some(index);
                    }
                }
            }
        }
        let start = start.or(default_index);
        let Some(start) = start else {
            return Ok(Flow::Normal(JsValue::Undefined));
        };
        // Hoist function declarations from every case body.
        let flattened: Vec<Stmt> = cases[start..]
            .iter()
            .flat_map(|case| case.consequent.iter().cloned())
            .collect();
        self.hoist_functions(&flattened.clone(), block_env);
        let mut last = JsValue::Undefined;
        for stmt in &flattened {
            match self.exec_stmt(stmt)? {
                Flow::Normal(value) => last = value,
                Flow::Break(None) => {
                    return Ok(Flow::Normal(last));
                }
                other => return Ok(other),
            }
        }
        Ok(Flow::Normal(last))
    }

    /// Whether a flow should exit the current loop normally.
    /// Returns `Some(flow)` when the loop must stop (normal
    /// exit, return, or a break for an outer label).
    fn loop_should_stop(flow: &Flow, label: Option<&str>) -> Option<Flow> {
        match flow {
            Flow::Normal(_) => None,
            Flow::Continue(None) => None,
            Flow::Continue(Some(name)) if label == Some(name.as_str()) => None,
            Flow::Break(None) => Some(Flow::Normal(JsValue::Undefined)),
            Flow::Break(Some(name)) if label == Some(name.as_str()) => {
                Some(Flow::Normal(JsValue::Undefined))
            }
            other => Some(other.clone()),
        }
    }

    fn exec_while(&mut self, test: &Expr, body: &Stmt, label: Option<&str>) -> FlowResult<Flow> {
        let mut last = JsValue::Undefined;
        loop {
            let condition = self.eval_expr(test)?;
            if !condition.to_boolean() {
                break;
            }
            let flow = self.exec_stmt(body)?;
            last = flow.value();
            if let Some(stop) = Self::loop_should_stop(&flow, label) {
                return Ok(stop);
            }
        }
        Ok(Flow::Normal(last))
    }

    fn exec_do_while(&mut self, body: &Stmt, test: &Expr, label: Option<&str>) -> FlowResult<Flow> {
        let mut last: JsValue;
        loop {
            let flow = self.exec_stmt(body)?;
            last = flow.value();
            if let Some(stop) = Self::loop_should_stop(&flow, label) {
                return Ok(stop);
            }
            let condition = self.eval_expr(test)?;
            if !condition.to_boolean() {
                break;
            }
        }
        Ok(Flow::Normal(last))
    }

    fn exec_for_classic(
        &mut self,
        init: &Option<ForInit>,
        test: &Option<Expr>,
        update: &Option<Expr>,
        body: &Stmt,
        label: Option<&str>,
    ) -> FlowResult<Flow> {
        match init {
            Some(ForInit::Let(declarations)) | Some(ForInit::Const(declarations)) => {
                let mutable = matches!(init, Some(ForInit::Let(_)));
                return self.exec_for_let(declarations, test, update, body, label, mutable);
            }
            _ => {}
        }
        if let Some(init) = init {
            match init {
                ForInit::Var(declarations) => {
                    self.exec_declarations(declarations, DeclKind::Var)?;
                }
                ForInit::Let(declarations) => {
                    self.exec_declarations(declarations, DeclKind::Let)?;
                }
                ForInit::Const(declarations) => {
                    self.exec_declarations(declarations, DeclKind::Const)?;
                }
                ForInit::Expr(expr) => {
                    self.eval_expr(expr)?;
                }
            }
        }
        let mut last = JsValue::Undefined;
        loop {
            if let Some(test) = test {
                let condition = self.eval_expr(test)?;
                if !condition.to_boolean() {
                    break;
                }
            }
            let flow = self.exec_stmt(body)?;
            last = flow.value();
            if let Some(stop) = Self::loop_should_stop(&flow, label) {
                return Ok(stop);
            }
            if let Some(update) = update {
                self.eval_expr(update)?;
            }
        }
        Ok(Flow::Normal(last))
    }

    fn exec_for_let(
        &mut self,
        declarations: &[crate::ast::stmt::VarDeclarator],
        test: &Option<Expr>,
        update: &Option<Expr>,
        body: &Stmt,
        label: Option<&str>,
        mutable: bool,
    ) -> FlowResult<Flow> {
        let outer_env = self.env.clone();
        let saved = self.env.clone();
        let result =
            self.exec_for_let_inner(declarations, test, update, body, label, mutable, &outer_env);
        self.env = saved;
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn exec_for_let_inner(
        &mut self,
        declarations: &[crate::ast::stmt::VarDeclarator],
        test: &Option<Expr>,
        update: &Option<Expr>,
        body: &Stmt,
        label: Option<&str>,
        mutable: bool,
        outer_env: &Environment,
    ) -> FlowResult<Flow> {
        let mut names: Vec<String> = Vec::new();
        for declaration in declarations {
            collect_pattern_names(&declaration.pattern, &mut names);
        }
        let head_env = outer_env.child(false);
        self.env = head_env.clone();
        for declaration in declarations {
            let value = match &declaration.init {
                Some(init) => self.eval_expr(init)?,
                None => JsValue::Undefined,
            };
            self.bind_pattern(&declaration.pattern, value, &head_env, mutable, false)?;
        }
        // Per-iteration bindings: each iteration gets a fresh
        // environment seeded from the previous iteration's
        // values, and the update runs in the next iteration's
        // environment — closures from one iteration therefore
        // keep that iteration's values.
        let mut snapshot: Vec<(String, JsValue)> = names
            .iter()
            .map(|name| {
                (
                    name.clone(),
                    head_env.get(name).unwrap_or(JsValue::Undefined),
                )
            })
            .collect();
        let mut last = JsValue::Undefined;
        loop {
            let iter_env = outer_env.child(false);
            for (name, value) in &snapshot {
                iter_env.define_binding(name, value.clone(), mutable);
            }
            self.env = iter_env.clone();
            if let Some(test) = test {
                let condition = self.eval_expr(test)?;
                let passed = condition.to_boolean();
                self.env = head_env.clone();
                if !passed {
                    break;
                }
            }
            self.env = iter_env.clone();
            let flow = self.exec_stmt(body);
            self.env = head_env.clone();
            let flow = flow?;
            last = flow.value();
            if let Some(stop) = Self::loop_should_stop(&flow, label) {
                return Ok(stop);
            }
            let next_env = outer_env.child(false);
            for name in &names {
                let value = iter_env.get(name).unwrap_or(JsValue::Undefined);
                next_env.define_binding(name, value, mutable);
            }
            self.env = next_env.clone();
            if let Some(update) = update {
                let update_result = self.eval_expr(update);
                self.env = head_env.clone();
                update_result?;
            }
            snapshot = names
                .iter()
                .map(|name| {
                    (
                        name.clone(),
                        next_env.get(name).unwrap_or(JsValue::Undefined),
                    )
                })
                .collect();
        }
        Ok(Flow::Normal(last))
    }

    fn assign_identifier(&mut self, name: &str, value: JsValue) -> FlowResult<()> {
        let in_global = self.global_env.has_own_local(name);
        match self.env.assign(name, value.clone()) {
            AssignOutcome::Assigned => {
                if in_global {
                    self.mirror_global(name, &value);
                }
                Ok(())
            }
            AssignOutcome::Immutable => Err(type_error("Assignment to constant variable.")),
            AssignOutcome::NotFound => {
                // Sloppy-mode assignment creates a global binding.
                self.global_env.define(name, value.clone());
                self.mirror_global(name, &value);
                Ok(())
            }
        }
    }

    /// Stack-VM delegation: assign an identifier (sloppy global
    /// creation included), exactly as the tree-walker does.
    pub(crate) fn assign_identifier_pub(&mut self, name: &str, value: JsValue) -> FlowResult<()> {
        self.assign_identifier(name, value)
    }

    /// Stack-VM delegation: evaluate a binary operation with
    /// tree-walker semantics (ToPrimitive, string concat, …).
    pub(crate) fn eval_binary_op_pub(
        &mut self,
        op: BinaryOp,
        left: &JsValue,
        right: &JsValue,
    ) -> FlowResult<JsValue> {
        self.eval_binary_op(op, left, right)
    }

    /// Stack-VM delegation: identifier load, mirroring the
    /// tree-walker's `ExprKind::Identifier` evaluation
    /// (environment chain, then `globalThis` properties, then
    /// ReferenceError).
    pub(crate) fn load_name_vm(&mut self, name: &str) -> FlowResult<JsValue> {
        if let Some(value) = self.env.get(name) {
            return Ok(value);
        }
        if let Some(obj) = self.global_object.as_object() {
            if obj.has(name) {
                return self.get_property(&self.global_object.clone(), name);
            }
        }
        Err(reference_error(format!("{name} is not defined")))
    }

    /// Stack-VM delegation: identifier load that yields
    /// `undefined` for undeclared names (the `typeof x` path).
    pub(crate) fn load_name_or_undefined_vm(&mut self, name: &str) -> JsValue {
        if let Some(value) = self.env.get(name) {
            return value;
        }
        if let Some(obj) = self.global_object.as_object() {
            if obj.has(name) {
                return self
                    .get_property(&self.global_object.clone(), name)
                    .unwrap_or(JsValue::Undefined);
            }
        }
        JsValue::Undefined
    }

    /// Stack-VM delegation: define a let/const/var-style binding
    /// in the current environment, mirroring to `globalThis`
    /// when the current (or var-scope) environment is global.
    pub(crate) fn define_name_vm(&mut self, name: &str, value: JsValue, mutable: bool) {
        // let/const bindings live only in the declarative
        // environment — even at top level they are NOT mirrored
        // onto globalThis (unlike var/function declarations).
        self.env.define_binding(name, value, mutable);
    }

    pub(crate) fn define_var_vm(&mut self, name: &str, value: JsValue) {
        self.env.define_var(name, value.clone());
        if self.env.var_scope_env().same(&self.global_env) {
            self.mirror_global(name, &value);
        }
    }

    /// Whether `env` is the global environment (Stack-VM
    /// delegation): script-level slots are observable through
    /// `globalThis` and the global environment during property
    /// access, function-level slots are not (captured names stay
    /// environment-backed), so property materialisation only
    /// applies to global frames.
    pub(crate) fn env_is_global_vm(&self, env: &Environment) -> bool {
        env.same(&self.global_env)
    }

    /// Stack-VM delegation (M2-15): write unit-scope frame slots
    /// back into the var-scope environment `var_env`, mirroring
    /// `var` slots onto `globalThis` when that environment is
    /// the global one. `let`/`const`/parameter slots never mirror.
    /// Only slots marked dirty (written since the last flush or
    /// reload) are written; flushed slots clear their flag.
    pub(crate) fn flush_local_slots_vm(
        &self,
        var_env: &Environment,
        locals: &[crate::vm::bytecode::LocalSlot],
        slots: &[JsValue],
        dirty: &mut [bool],
    ) {
        let mirror = var_env.same(&self.global_env);
        for (index, local) in locals.iter().enumerate() {
            if !local.unit_scope {
                continue;
            }
            if !matches!(dirty.get(index), Some(true)) {
                continue;
            }
            let Some(value) = slots.get(index) else {
                continue;
            };
            var_env.define_binding(&local.name, value.clone(), local.kind.mutable());
            if mirror && matches!(local.kind, crate::vm::bytecode::LocalKind::Var) {
                self.mirror_global(&local.name, value);
            }
            if let Some(flag) = dirty.get_mut(index) {
                *flag = false;
            }
        }
    }

    /// Stack-VM delegation (M2-15): reload unit-scope frame slots
    /// from `var_env` after a call, so mutations a callee made
    /// through the shared environment (captured or global
    /// bindings) become visible to the caller frame again.
    /// Slots with no own binding in `var_env` keep their value
    /// (and their dirty flag).
    ///
    /// Reload only applies to global frames: a function frame's
    /// var-scope environment is a fresh record the callee's
    /// environment chain cannot reach (names a closure captured
    /// from it stay environment-backed, never slotted), so its
    /// own bindings cannot change under a call.
    pub(crate) fn reload_local_slots_vm(
        &self,
        var_env: &Environment,
        locals: &[crate::vm::bytecode::LocalSlot],
        slots: &mut [JsValue],
        dirty: &mut [bool],
    ) {
        if !var_env.same(&self.global_env) {
            return;
        }
        for (index, local) in locals.iter().enumerate() {
            if !local.unit_scope {
                continue;
            }
            if let Some(value) = var_env.get_own_local(&local.name) {
                if let Some(slot) = slots.get_mut(index) {
                    *slot = value;
                } else {
                    continue;
                }
                if let Some(flag) = dirty.get_mut(index) {
                    *flag = false;
                }
            }
        }
    }

    /// Stack-VM delegation: create a closure value from a
    /// compiled function template, capturing the current
    /// environment by reference (shared `Rc` record).
    pub(crate) fn make_closure_vm(
        &self,
        template: &crate::vm::bytecode::FunctionTemplate,
    ) -> JsValue {
        let uf = UserFunction {
            name: template.name.clone(),
            params: template.params.clone(),
            body: UserBody::Block(template.body.clone()),
            env: self.env.clone(),
            is_async: false,
            is_arrow: false,
            captured_this: JsValue::Undefined,
            home_object: None,
            super_class: None,
            self_name: false,
            compiled: None,
        };
        self.make_function_value(uf, true)
    }

    /// Select the execution engine (differential testing).
    pub(crate) fn set_exec_mode(&mut self, mode: ExecMode) {
        self.exec_mode = mode;
    }

    /// Assign a value to a target expression (identifier, member,
    /// or destructuring pattern).
    fn assign_to_target(&mut self, target: &Expr, value: JsValue) -> FlowResult<()> {
        match &target.kind {
            ExprKind::Identifier(name) => self.assign_identifier(name, value),
            ExprKind::Member(op, object, property) => {
                let base = self.eval_expr(object)?;
                let key = self.member_key(*op, property)?;
                self.set_property_key(&base, &key, value)?;
                Ok(())
            }
            ExprKind::Array(_) | ExprKind::Object(_) => {
                let Some(pattern) = expr_to_pattern(target) else {
                    return Err(type_error("Invalid assignment target"));
                };
                let env = self.env.clone();
                self.bind_pattern(&pattern, value, &env, true, false)
            }
            _ => Err(type_error("Invalid assignment target")),
        }
    }

    fn exec_for_in_of(
        &mut self,
        left: &ForInit,
        right: &Expr,
        body: &Stmt,
        is_await: bool,
        is_of: bool,
        label: Option<&str>,
    ) -> FlowResult<Flow> {
        let iterable = self.eval_expr(right)?;
        if is_of {
            if let JsValue::String(text) = &iterable {
                let chars: Vec<JsValue> = text
                    .chars()
                    .map(|c| JsValue::String(c.to_string()))
                    .collect();
                return self.exec_for_of_values(left, chars, body, is_await, label);
            }
            if !self.is_array_value(&iterable) {
                return Err(type_error(format!(
                    "{} is not iterable",
                    iterable.type_of()
                )));
            }
            // Live array iteration: length is re-read each step.
            let mut index = 0usize;
            loop {
                let length_value = self.get_property(&iterable, "length")?;
                let length_number = self.to_number_value(&length_value)?;
                let len = length_to_usize(length_number)?;
                if index >= len {
                    break;
                }
                let mut item = self.get_property(&iterable, &index.to_string())?;
                if is_await {
                    item = self.await_value(item)?;
                }
                if let Some(stop) = self.exec_for_iteration(left, item, body, label)? {
                    return Ok(stop);
                }
                index += 1;
            }
            Ok(Flow::Normal(JsValue::Undefined))
        } else {
            let keys = self.for_in_keys(&iterable)?;
            let items: Vec<JsValue> = keys.into_iter().map(JsValue::String).collect();
            self.exec_for_of_values(left, items, body, false, label)
        }
    }

    fn exec_for_of_values(
        &mut self,
        left: &ForInit,
        items: Vec<JsValue>,
        body: &Stmt,
        is_await: bool,
        label: Option<&str>,
    ) -> FlowResult<Flow> {
        for item in items {
            let item = if is_await {
                self.await_value(item)?
            } else {
                item
            };
            if let Some(stop) = self.exec_for_iteration(left, item, body, label)? {
                return Ok(stop);
            }
        }
        Ok(Flow::Normal(JsValue::Undefined))
    }

    /// Bind one iteration value and run the loop body. Returns
    /// `Some(flow)` when the loop must stop.
    fn exec_for_iteration(
        &mut self,
        left: &ForInit,
        item: JsValue,
        body: &Stmt,
        label: Option<&str>,
    ) -> FlowResult<Option<Flow>> {
        let outer_env = self.env.clone();
        let body_env = match left {
            ForInit::Var(declarations) => {
                for declaration in declarations {
                    self.bind_pattern(&declaration.pattern, item.clone(), &outer_env, true, true)?;
                }
                outer_env.clone()
            }
            ForInit::Let(declarations) | ForInit::Const(declarations) => {
                let mutable = matches!(left, ForInit::Let(_));
                let iter_env = outer_env.child(false);
                for declaration in declarations {
                    self.bind_pattern(
                        &declaration.pattern,
                        item.clone(),
                        &iter_env,
                        mutable,
                        false,
                    )?;
                }
                iter_env
            }
            ForInit::Expr(expr) => {
                self.assign_to_target(expr, item)?;
                outer_env.clone()
            }
        };
        self.env = body_env;
        let flow = self.exec_stmt(body);
        self.env = outer_env;
        let flow = flow?;
        Ok(Self::loop_should_stop(&flow, label))
    }

    /// Enumerable keys for `for...in`, walking the prototype
    /// chain. Nullish and primitive inputs follow the spec:
    /// null/undefined iterate zero times without throwing.
    fn for_in_keys(&mut self, base: &JsValue) -> FlowResult<Vec<String>> {
        if matches!(base, JsValue::Null | JsValue::Undefined) {
            return Ok(Vec::new());
        }
        if let JsValue::String(text) = base {
            return Ok((0..crate::value::string::utf16_len(text))
                .map(|i| i.to_string())
                .collect());
        }
        if !base.is_object() {
            return Ok(Vec::new());
        }
        let mut keys: Vec<String> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut current: Option<JsValue> = Some(base.clone());
        let mut guard = 0;
        while let Some(value) = current {
            guard += 1;
            if guard > 10_000 {
                break;
            }
            for key in self.enumerable_own_keys(&value)? {
                if seen.insert(key.clone()) {
                    keys.push(key);
                }
            }
            let proto = self.get_prototype_of(&value)?;
            current = if matches!(proto, JsValue::Null) {
                None
            } else {
                Some(proto)
            };
        }
        Ok(keys)
    }

    /// Build a class value from its declaration parts.
    pub(crate) fn make_class_value(
        &mut self,
        class_name: Option<String>,
        super_expr: Option<&Expr>,
        methods: &[crate::ast::expr::ClassMethod],
        fields: &[ClassField],
    ) -> FlowResult<JsValue> {
        let super_value: Option<JsValue> = match super_expr {
            Some(expr) => {
                let value = self.eval_expr(expr)?;
                if value.is_object() || matches!(value, JsValue::Null) {
                    Some(value)
                } else {
                    return Err(type_error(
                        "Class extends value is not a constructor or null",
                    ));
                }
            }
            None => None,
        };
        let display_name = class_name.clone().unwrap_or_default();
        let defining_env = self.env.clone();
        let class_env = defining_env.child(false);

        let prototype_link: Option<JsValue> = match &super_value {
            Some(JsValue::Null) => None,
            Some(super_ctor) => Some(self.ctor_prototype_of_value(super_ctor)),
            None => Some(self.object_prototype.clone()),
        };
        let prototype_obj = JsObject::with_prototype("Object", prototype_link);
        let prototype_value = JsValue::Object(prototype_obj.clone());

        let ctor_obj = JsObject::new("Function");
        // A derived class constructor's [[Prototype]] is the
        // superclass constructor (statics inherit through it,
        // and `super.prop` in static methods finds the
        // superclass there); plain classes link to
        // %Function.prototype%.
        let ctor_prototype = match &super_value {
            Some(super_ctor @ JsValue::Object(_)) | Some(super_ctor @ JsValue::Function(_)) => {
                super_ctor.clone()
            }
            _ => self.function_prototype.clone(),
        };
        ctor_obj.set_prototype_value(Some(ctor_prototype));
        ctor_obj.set("name", JsValue::String(display_name.clone()));
        ctor_obj.set("length", JsValue::Number(0.0));
        let ctor_value = JsValue::Function(ctor_obj.clone());
        if let Some(name) = &class_name {
            class_env.define_binding(name, ctor_value.clone(), false);
        }
        ctor_obj.define_descriptor(
            "prototype",
            PropDesc::data_attrs(prototype_value.clone(), true, false, false),
        );
        prototype_obj.define_descriptor(
            "constructor",
            PropDesc::data_attrs(ctor_value.clone(), true, false, true),
        );

        let mut constructor_uf: Option<Box<UserFunction>> = None;
        for method in methods {
            let key = self.resolve_static_key(&method.key, &class_env)?;
            let is_static = method.is_static;
            let home = if is_static {
                ctor_value.clone()
            } else {
                prototype_value.clone()
            };
            // Function name inference applies to string keys
            // only; symbol-keyed methods get the empty name.
            let uf_name = match (&method.kind, &key) {
                (crate::ast::expr::ClassMethodKind::Get, PropKey::Str(s)) => {
                    Some(format!("get {s}"))
                }
                (crate::ast::expr::ClassMethodKind::Set, PropKey::Str(s)) => {
                    Some(format!("set {s}"))
                }
                (_, PropKey::Str(s)) => Some(s.clone()),
                _ => Some(String::new()),
            };
            let uf = UserFunction {
                name: uf_name,
                params: method.params.clone(),
                body: UserBody::Block(method.body.clone()),
                env: class_env.clone(),
                is_async: method.is_async,
                is_arrow: false,
                captured_this: JsValue::Undefined,
                home_object: Some(home),
                super_class: if matches!(
                    method.kind,
                    crate::ast::expr::ClassMethodKind::Constructor
                ) {
                    super_value.clone()
                } else {
                    None
                },
                self_name: false,
                compiled: None,
            };
            if matches!(method.kind, crate::ast::expr::ClassMethodKind::Constructor) {
                constructor_uf = Some(Box::new(uf));
                continue;
            }
            let target_obj = if is_static {
                ctor_obj.clone()
            } else {
                prototype_obj.clone()
            };
            let fn_value = self.make_function_value(uf, false);
            match method.kind {
                crate::ast::expr::ClassMethodKind::Method
                | crate::ast::expr::ClassMethodKind::Constructor => {
                    target_obj.define_descriptor_key(
                        &key,
                        PropDesc::data_attrs(fn_value, true, false, true),
                    );
                }
                crate::ast::expr::ClassMethodKind::Get | crate::ast::expr::ClassMethodKind::Set => {
                    let existing = target_obj.own_descriptor_key(&key);
                    let (mut get, mut set) = match &existing {
                        Some(desc) if desc.is_accessor() => (desc.getter(), desc.setter()),
                        _ => (None, None),
                    };
                    if matches!(method.kind, crate::ast::expr::ClassMethodKind::Get) {
                        get = Some(fn_value);
                    } else {
                        set = Some(fn_value);
                    }
                    target_obj
                        .define_descriptor_key(&key, PropDesc::accessor(get, set, false, true));
                }
            }
        }

        // Static fields initialise at definition time.
        for field in fields.iter().filter(|f| f.is_static) {
            let key = self.resolve_static_key(&field.key, &class_env)?;
            let snapshot = self.snapshot_exec();
            self.env = class_env.clone();
            self.this = ctor_value.clone();
            let value = match &field.init {
                Some(init) => self.eval_expr(init),
                None => Ok(JsValue::Undefined),
            };
            self.restore_exec(snapshot);
            let value = value?;
            ctor_obj.define_descriptor_key(&key, PropDesc::data_attrs(value, true, true, true));
        }
        // Instance field keys resolve now; initialisers run per
        // instance at construction.
        let mut resolved_fields: Vec<ResolvedField> = Vec::new();
        for field in fields.iter().filter(|f| !f.is_static) {
            let key = self.resolve_static_key(&field.key, &class_env)?;
            resolved_fields.push(ResolvedField {
                key,
                init: field.init.clone(),
            });
        }

        let data = crate::value::object::ClassData {
            name: display_name,
            constructor: constructor_uf,
            super_class: super_value,
            prototype: prototype_value,
            fields: resolved_fields,
            env: class_env,
        };
        ctor_obj.set_callable(CallableData::Class(data));
        Ok(ctor_value)
    }

    fn ctor_prototype_of_value(&self, ctor: &JsValue) -> JsValue {
        match ctor.as_object().and_then(|o| o.get_own("prototype")) {
            Some(proto) if proto.is_object() => proto,
            _ => self.object_prototype.clone(),
        }
    }

    fn member_key(&mut self, op: MemberOp, property: &Expr) -> FlowResult<PropKey> {
        match op {
            MemberOp::Dot => {
                if let ExprKind::Identifier(name) = &property.kind {
                    Ok(PropKey::Str(name.clone()))
                } else {
                    Err(FlowError::Engine(VortexError::Internal(
                        "dot member without identifier".to_string(),
                    )))
                }
            }
            MemberOp::Bracket => {
                let value = self.eval_expr(property)?;
                self.to_property_key(&value)
            }
        }
    }
}

/// Convert an assignment-target expression into a binding pattern
/// (for destructuring assignment).
fn expr_to_pattern(expr: &Expr) -> Option<BindingPattern> {
    match &expr.kind {
        ExprKind::Identifier(name) => Some(BindingPattern::Identifier(name.clone())),
        ExprKind::Array(elements) => {
            let mut patterns: Vec<Option<crate::ast::expr::ArrayPatternElement>> = Vec::new();
            for element in elements {
                match element {
                    Some(element_expr) => {
                        if matches!(element_expr.kind, ExprKind::Spread(_)) {
                            patterns.push(None);
                        } else {
                            patterns.push(expr_to_pattern(element_expr).map(|pattern| {
                                crate::ast::expr::ArrayPatternElement {
                                    pattern,
                                    default: None,
                                }
                            }));
                        }
                    }
                    None => patterns.push(None),
                }
            }
            Some(BindingPattern::Array(patterns))
        }
        ExprKind::Object(properties) => {
            let mut entries = Vec::new();
            for property in properties {
                if matches!(property.kind, PropertyKind::Spread) {
                    continue;
                }
                entries.push(crate::ast::expr::ObjectBindingProperty {
                    key: property.key.clone(),
                    pattern: expr_to_pattern(&property.value)?,
                    default: None,
                });
            }
            Some(BindingPattern::Object(entries))
        }
        ExprKind::Spread(inner) => {
            let inner_pattern = expr_to_pattern(inner)?;
            Some(BindingPattern::Rest(Box::new(inner_pattern)))
        }
        _ => None,
    }
}

impl Interpreter {
    /// The `super` home object's prototype, for `super.prop`.
    fn super_prototype_base(&mut self) -> FlowResult<JsValue> {
        let Some(frame) = self.frames.last() else {
            return Err(type_error("'super' keyword unexpected here"));
        };
        let Some(home) = frame.home_object.clone() else {
            return Err(type_error("'super' keyword unexpected here"));
        };
        self.get_prototype_of(&home)
    }

    fn apply_compound(
        &mut self,
        op: AssignOp,
        current: JsValue,
        rhs: JsValue,
    ) -> FlowResult<JsValue> {
        let binary = match op {
            AssignOp::Assign => return Ok(rhs),
            AssignOp::AddAssign => BinaryOp::Add,
            AssignOp::SubAssign => BinaryOp::Sub,
            AssignOp::MulAssign => BinaryOp::Mul,
            AssignOp::DivAssign => BinaryOp::Div,
            AssignOp::ModAssign => BinaryOp::Mod,
            AssignOp::PowAssign => BinaryOp::Pow,
            AssignOp::ShlAssign => BinaryOp::Shl,
            AssignOp::ShrAssign => BinaryOp::Shr,
            AssignOp::UShrAssign => BinaryOp::UShr,
            AssignOp::AndAssign => BinaryOp::BitAnd,
            AssignOp::OrAssign => BinaryOp::BitOr,
            AssignOp::XorAssign => BinaryOp::BitXor,
        };
        self.eval_binary_op(binary, &current, &rhs)
    }

    /// Evaluate an expression.
    pub(crate) fn eval_expr(&mut self, expr: &Expr) -> FlowResult<JsValue> {
        match &expr.kind {
            ExprKind::Null => Ok(JsValue::Null),
            ExprKind::Undefined => Ok(JsValue::Undefined),
            ExprKind::Bool(b) => Ok(JsValue::Bool(*b)),
            ExprKind::Number(n) => Ok(JsValue::Number(*n)),
            ExprKind::String(s) => Ok(JsValue::String(s.clone())),
            ExprKind::Template { parts } => {
                let mut out = String::new();
                for part in parts {
                    match part {
                        crate::ast::expr::TemplatePart::Raw(text) => out.push_str(text),
                        crate::ast::expr::TemplatePart::Expr(inner) => {
                            let value = self.eval_expr(inner)?;
                            out.push_str(&self.to_js_string(&value)?);
                        }
                    }
                }
                Ok(JsValue::String(out))
            }
            ExprKind::This => Ok(self.this.clone()),
            ExprKind::Identifier(name) => {
                if let Some(value) = self.env.get(name) {
                    return Ok(value);
                }
                if let Some(obj) = self.global_object.as_object() {
                    if obj.has(name) {
                        return self.get_property(&self.global_object.clone(), name);
                    }
                }
                Err(reference_error(format!("{name} is not defined")))
            }
            ExprKind::Binary(op, left, right) => {
                let l = self.eval_expr(left)?;
                let r = self.eval_expr(right)?;
                self.eval_binary_op(*op, &l, &r)
            }
            ExprKind::Unary(op, operand, _prefix) => {
                if matches!(op, UnaryOp::Typeof) {
                    if let ExprKind::Identifier(name) = &operand.kind {
                        let found = self.env.get(name).is_some()
                            || self
                                .global_object
                                .as_object()
                                .map(|obj| obj.has(name))
                                .unwrap_or(false);
                        if !found {
                            return Ok(JsValue::String("undefined".to_string()));
                        }
                    }
                }
                self.eval_unary_expr(*op, operand)
            }
            ExprKind::Logical(op, left, right) => {
                let l = self.eval_expr(left)?;
                match op {
                    LogicalOp::And => {
                        if !l.to_boolean() {
                            Ok(l)
                        } else {
                            self.eval_expr(right)
                        }
                    }
                    LogicalOp::Or => {
                        if l.to_boolean() {
                            Ok(l)
                        } else {
                            self.eval_expr(right)
                        }
                    }
                    LogicalOp::NullishCoalescing => {
                        if !l.is_nullish() {
                            Ok(l)
                        } else {
                            self.eval_expr(right)
                        }
                    }
                }
            }
            ExprKind::Assign(op, target, value) => self.eval_assign(*op, target, value),
            ExprKind::Update { op, target, prefix } => self.eval_update(*op, target, *prefix),
            ExprKind::Member(op, object, property) => {
                let base = self.eval_expr(object)?;
                let key = self.member_key(*op, property)?;
                self.get_property_key(&base, &key)
            }
            ExprKind::SuperMember(op, property) => {
                let key = self.member_key(*op, property)?;
                let base = self.super_prototype_base()?;
                let receiver = self.this.clone();
                self.get_with_receiver_key(&base, &key, receiver)
            }
            ExprKind::SuperCall(args) => {
                let values = self.eval_arguments(args)?;
                self.eval_super_call(values)
            }
            ExprKind::Call { callee, args } => self.eval_call(callee, args),
            ExprKind::New { callee, args } => {
                let ctor = self.eval_callee_value(callee)?;
                let values = self.eval_arguments(args)?;
                self.construct_value(ctor, values)
            }
            ExprKind::Conditional {
                test,
                consequent,
                alternate,
            } => {
                let condition = self.eval_expr(test)?;
                if condition.to_boolean() {
                    self.eval_expr(consequent)
                } else {
                    self.eval_expr(alternate)
                }
            }
            ExprKind::Array(elements) => self.eval_array_literal(elements),
            ExprKind::Object(properties) => self.eval_object_literal(properties),
            ExprKind::Function {
                name,
                params,
                body,
                is_async,
                ..
            } => {
                let named = name.is_some();
                let env = if named {
                    self.env.child(false)
                } else {
                    self.env.clone()
                };
                let uf = UserFunction {
                    name: name.clone(),
                    params: params.clone(),
                    body: UserBody::Block(body.clone()),
                    env,
                    is_async: *is_async,
                    is_arrow: false,
                    captured_this: JsValue::Undefined,
                    home_object: None,
                    super_class: None,
                    self_name: named,
                    compiled: None,
                };
                Ok(self.make_function_value(uf, !is_async))
            }
            ExprKind::ArrowFunction {
                params,
                body,
                is_async,
            } => {
                let home = self
                    .frames
                    .last()
                    .and_then(|frame| frame.home_object.clone());
                let uf_body = match body {
                    ArrowBody::Expr(expr) => UserBody::Expr(expr.clone()),
                    ArrowBody::Block(stmts) => UserBody::Block(stmts.clone()),
                };
                let uf = UserFunction {
                    name: None,
                    params: params.clone(),
                    body: uf_body,
                    env: self.env.clone(),
                    is_async: *is_async,
                    is_arrow: true,
                    captured_this: self.this.clone(),
                    home_object: home,
                    super_class: None,
                    self_name: false,
                    compiled: None,
                };
                Ok(self.make_function_value(uf, false))
            }
            ExprKind::Class {
                name,
                super_class,
                methods,
                fields,
            } => self.make_class_value(name.clone(), super_class.as_deref(), methods, fields),
            ExprKind::Spread(inner) => self.eval_expr(inner),
            ExprKind::Yield { .. } => Err(syntax_error(
                "yield is only valid inside a generator function",
            )),
            ExprKind::Await(inner) => {
                let value = self.eval_expr(inner)?;
                self.await_value(value)
            }
            ExprKind::Sequence(exprs) => {
                let mut last = JsValue::Undefined;
                for inner in exprs {
                    last = self.eval_expr(inner)?;
                }
                Ok(last)
            }
            ExprKind::Void(inner) => {
                self.eval_expr(inner)?;
                Ok(JsValue::Undefined)
            }
            ExprKind::Typeof(inner) => {
                if let ExprKind::Identifier(name) = &inner.kind {
                    let found = self.env.get(name).is_some()
                        || self
                            .global_object
                            .as_object()
                            .map(|obj| obj.has(name))
                            .unwrap_or(false);
                    return Ok(JsValue::String(if found {
                        let value = self.eval_expr(inner)?;
                        value.type_of().to_string()
                    } else {
                        "undefined".to_string()
                    }));
                }
                let value = self.eval_expr(inner)?;
                Ok(JsValue::String(value.type_of().to_string()))
            }
            ExprKind::Delete(inner) => {
                if let ExprKind::Member(op, object, property) = &inner.kind {
                    let base = self.eval_expr(object)?;
                    let key = self.member_key(*op, property)?;
                    return Ok(JsValue::Bool(self.delete_property_key(&base, &key)?));
                }
                if let ExprKind::Identifier(name) = &inner.kind {
                    let unresolvable = self.env.get(name).is_none()
                        && !self
                            .global_object
                            .as_object()
                            .map(|obj| obj.has(name))
                            .unwrap_or(false);
                    return Ok(JsValue::Bool(unresolvable));
                }
                self.eval_expr(inner)?;
                Ok(JsValue::Bool(true))
            }
            ExprKind::TaggedTemplate { tag, parts } => {
                let tag_value = self.eval_expr(tag)?;
                let mut raw_parts: Vec<String> = Vec::new();
                let mut values: Vec<JsValue> = Vec::new();
                let mut current = String::new();
                for part in parts {
                    match part {
                        crate::ast::expr::TemplatePart::Raw(text) => {
                            current.push_str(text);
                        }
                        crate::ast::expr::TemplatePart::Expr(inner) => {
                            raw_parts.push(std::mem::take(&mut current));
                            values.push(self.eval_expr(inner)?);
                        }
                    }
                }
                raw_parts.push(current);
                let strings: Vec<JsValue> = raw_parts.into_iter().map(JsValue::String).collect();
                let strings_array = self.create_array(strings);
                let mut args = vec![strings_array];
                args.extend(values);
                self.call_value(tag_value, JsValue::Undefined, args)
            }
        }
    }

    fn eval_super_call(&mut self, args: Vec<JsValue>) -> FlowResult<JsValue> {
        let (super_class, fields, class_env) = {
            let frame = self
                .frames
                .last()
                .ok_or_else(|| type_error("'super' keyword unexpected here"))?;
            let Some(super_class) = frame.super_class.clone() else {
                return Err(type_error(
                    "super() is only valid in a derived class constructor",
                ));
            };
            (
                super_class,
                frame.class_fields.clone(),
                frame.class_env.clone(),
            )
        };
        if let Some(frame) = self.frames.last_mut() {
            frame.super_called = true;
        }
        let this_value = self.this.clone();
        let result = self.construct_with_this(&super_class, this_value.clone(), args)?;
        let bound_this = if result.is_object() {
            result
        } else {
            this_value
        };
        self.this = bound_this.clone();
        if let Some(frame) = self.frames.last_mut() {
            frame.bound_this = Some(bound_this.clone());
        }
        let already = self
            .frames
            .last()
            .map(|frame| frame.fields_initialized)
            .unwrap_or(false);
        if !already {
            if let Some(frame) = self.frames.last_mut() {
                frame.fields_initialized = true;
            }
            let env = class_env.unwrap_or_else(|| self.env.clone());
            self.init_class_fields(&fields, &bound_this, &env)?;
        }
        Ok(self.this.clone())
    }

    /// Evaluate a callee expression to (function, this) without
    /// invoking it.
    fn eval_callee(&mut self, callee: &Expr) -> FlowResult<(JsValue, JsValue)> {
        match &callee.kind {
            ExprKind::Member(op, object, property) => {
                let base = self.eval_expr(object)?;
                let key = self.member_key(*op, property)?;
                let func = self.get_property_key(&base, &key)?;
                Ok((func, base))
            }
            ExprKind::SuperMember(op, property) => {
                let key = self.member_key(*op, property)?;
                let base = self.super_prototype_base()?;
                let receiver = self.this.clone();
                let func = self.get_with_receiver_key(&base, &key, receiver.clone())?;
                Ok((func, receiver))
            }
            _ => {
                let func = self.eval_expr(callee)?;
                Ok((func, JsValue::Undefined))
            }
        }
    }

    fn eval_callee_value(&mut self, callee: &Expr) -> FlowResult<JsValue> {
        Ok(self.eval_callee(callee)?.0)
    }

    fn eval_arguments(&mut self, args: &[Expr]) -> FlowResult<Vec<JsValue>> {
        let mut values = Vec::new();
        for arg in args {
            if let ExprKind::Spread(inner) = &arg.kind {
                let spread = self.eval_expr(inner)?;
                values.extend(self.iterable_values(&spread)?);
            } else {
                values.push(self.eval_expr(arg)?);
            }
        }
        Ok(values)
    }

    fn eval_call(&mut self, callee: &Expr, args: &[Expr]) -> FlowResult<JsValue> {
        let (func, this_arg) = self.eval_callee(callee)?;
        let values = self.eval_arguments(args)?;
        self.call_value(func, this_arg, values)
    }

    fn eval_assign(
        &mut self,
        op: AssignOp,
        target: &Expr,
        value_expr: &Expr,
    ) -> FlowResult<JsValue> {
        match &target.kind {
            ExprKind::Member(mop, object, property) => {
                let base = self.eval_expr(object)?;
                let key = self.member_key(*mop, property)?;
                let current = if matches!(op, AssignOp::Assign) {
                    JsValue::Undefined
                } else {
                    self.get_property_key(&base, &key)?
                };
                let rhs = self.eval_expr(value_expr)?;
                let value = if matches!(op, AssignOp::Assign) {
                    rhs
                } else {
                    self.apply_compound(op, current, rhs)?
                };
                self.set_property_key(&base, &key, value.clone())?;
                Ok(value)
            }
            ExprKind::Identifier(name) => {
                let current = if matches!(op, AssignOp::Assign) {
                    JsValue::Undefined
                } else {
                    self.eval_expr(target)?
                };
                let rhs = self.eval_expr(value_expr)?;
                let value = if matches!(op, AssignOp::Assign) {
                    rhs
                } else {
                    self.apply_compound(op, current, rhs)?
                };
                self.assign_identifier(name, value.clone())?;
                Ok(value)
            }
            ExprKind::Array(_) | ExprKind::Object(_) => {
                let rhs = self.eval_expr(value_expr)?;
                self.assign_to_target(target, rhs.clone())?;
                Ok(rhs)
            }
            _ => Err(type_error("Invalid assignment target")),
        }
    }

    fn eval_update(&mut self, op: UpdateOp, target: &Expr, prefix: bool) -> FlowResult<JsValue> {
        let delta = match op {
            UpdateOp::Increment => 1.0,
            UpdateOp::Decrement => -1.0,
        };
        match &target.kind {
            ExprKind::Member(mop, object, property) => {
                let base = self.eval_expr(object)?;
                let key = self.member_key(*mop, property)?;
                let current = self.get_property_key(&base, &key)?;
                let old = self.to_number_value(&current)?;
                let new = old + delta;
                self.set_property_key(&base, &key, JsValue::Number(new))?;
                Ok(JsValue::Number(if prefix { new } else { old }))
            }
            _ => {
                let current = self.eval_expr(target)?;
                let old = self.to_number_value(&current)?;
                let new = old + delta;
                self.assign_to_target(target, JsValue::Number(new))?;
                Ok(JsValue::Number(if prefix { new } else { old }))
            }
        }
    }

    fn eval_array_literal(&mut self, elements: &[Option<Expr>]) -> FlowResult<JsValue> {
        let obj = JsObject::with_prototype("Array", Some(self.ctor_prototype("Array")));
        let mut count = 0usize;
        for element in elements {
            match element {
                None => count += 1,
                Some(expr) => {
                    if let ExprKind::Spread(inner) = &expr.kind {
                        let spread = self.eval_expr(inner)?;
                        for value in self.iterable_values(&spread)? {
                            obj.set(count.to_string(), value);
                            count += 1;
                        }
                    } else {
                        let value = self.eval_expr(expr)?;
                        obj.set(count.to_string(), value);
                        count += 1;
                    }
                }
            }
        }
        obj.define_descriptor(
            "length",
            PropDesc::data_attrs(JsValue::Number(count as f64), true, false, true),
        );
        Ok(JsValue::Object(obj))
    }

    fn function_expr_parts(&self, expr: &Expr) -> Option<(Vec<Param>, Vec<Stmt>, bool)> {
        if let ExprKind::Function {
            params,
            body,
            is_async,
            ..
        } = &expr.kind
        {
            Some((params.clone(), body.clone(), *is_async))
        } else {
            None
        }
    }

    fn eval_object_literal(
        &mut self,
        properties: &[crate::ast::expr::Property],
    ) -> FlowResult<JsValue> {
        let obj = JsObject::with_prototype("Object", Some(self.object_prototype.clone()));
        let obj_value = JsValue::Object(obj.clone());
        for property in properties {
            if matches!(property.kind, PropertyKind::Spread) {
                let source = self.eval_expr(&property.value)?;
                if source.is_nullish() {
                    continue;
                }
                for key in self.enumerable_own_keys_all(&source)? {
                    let value = self.get_property_key(&source, &key)?;
                    self.set_property_key(&obj_value, &key, value)?;
                }
                continue;
            }
            let key = self.resolve_static_key(&property.key, &self.env.clone())?;
            match property.kind {
                PropertyKind::Init => {
                    let value = self.eval_expr(&property.value)?;
                    obj.define_descriptor_key(&key, PropDesc::data_attrs(value, true, true, true));
                }
                PropertyKind::Method => {
                    let Some((params, body, is_async)) = self.function_expr_parts(&property.value)
                    else {
                        return Err(FlowError::Engine(VortexError::Internal(
                            "object method without function body".to_string(),
                        )));
                    };
                    let uf = UserFunction {
                        // Inferred method name applies to
                        // string keys only.
                        name: Some(match &key {
                            PropKey::Str(s) => s.clone(),
                            PropKey::Sym(_) => String::new(),
                        }),
                        params,
                        body: UserBody::Block(body),
                        env: self.env.clone(),
                        is_async,
                        is_arrow: false,
                        captured_this: JsValue::Undefined,
                        home_object: Some(obj_value.clone()),
                        super_class: None,
                        self_name: false,
                        compiled: None,
                    };
                    let fn_value = self.make_function_value(uf, false);
                    obj.define_descriptor_key(
                        &key,
                        PropDesc::data_attrs(fn_value, true, true, true),
                    );
                }
                PropertyKind::Get | PropertyKind::Set => {
                    let Some((params, body, is_async)) = self.function_expr_parts(&property.value)
                    else {
                        return Err(FlowError::Engine(VortexError::Internal(
                            "accessor without function body".to_string(),
                        )));
                    };
                    let uf_name = match (&property.kind, &key) {
                        (PropertyKind::Get, PropKey::Str(s)) => format!("get {s}"),
                        (PropertyKind::Set, PropKey::Str(s)) => format!("set {s}"),
                        _ => String::new(),
                    };
                    let uf = UserFunction {
                        name: Some(uf_name),
                        params,
                        body: UserBody::Block(body),
                        env: self.env.clone(),
                        is_async,
                        is_arrow: false,
                        captured_this: JsValue::Undefined,
                        home_object: Some(obj_value.clone()),
                        super_class: None,
                        self_name: false,
                        compiled: None,
                    };
                    let fn_value = self.make_function_value(uf, false);
                    let existing = obj.own_descriptor_key(&key);
                    let (mut get, mut set) = match &existing {
                        Some(desc) if desc.is_accessor() => (desc.getter(), desc.setter()),
                        _ => (None, None),
                    };
                    if matches!(property.kind, PropertyKind::Get) {
                        get = Some(fn_value);
                    } else {
                        set = Some(fn_value);
                    }
                    obj.define_descriptor_key(&key, PropDesc::accessor(get, set, true, true));
                }
                PropertyKind::Spread => {}
            }
        }
        Ok(obj_value)
    }

    fn eval_unary_expr(&mut self, op: UnaryOp, operand: &Expr) -> FlowResult<JsValue> {
        let value = self.eval_expr(operand)?;
        match op {
            UnaryOp::Neg => Ok(JsValue::Number(-self.to_number_value(&value)?)),
            UnaryOp::Pos => Ok(JsValue::Number(self.to_number_value(&value)?)),
            UnaryOp::Not => Ok(JsValue::Bool(!value.to_boolean())),
            UnaryOp::Typeof => Ok(JsValue::String(value.type_of().to_string())),
            UnaryOp::Void => Ok(JsValue::Undefined),
            UnaryOp::BitNot => {
                let n = to_int32(self.to_number_value(&value)?);
                Ok(JsValue::Number((!n) as f64))
            }
            UnaryOp::Delete => Ok(JsValue::Bool(true)),
        }
    }

    fn eval_binary_op(
        &mut self,
        op: BinaryOp,
        left: &JsValue,
        right: &JsValue,
    ) -> FlowResult<JsValue> {
        match op {
            BinaryOp::Add => {
                let l = self.to_primitive(left, "default")?;
                let r = self.to_primitive(right, "default")?;
                if matches!(l, JsValue::String(_)) || matches!(r, JsValue::String(_)) {
                    let ls = self.to_js_string(&l)?;
                    let rs = self.to_js_string(&r)?;
                    return Ok(JsValue::String(format!("{ls}{rs}")));
                }
                Ok(JsValue::Number(
                    self.to_number_value(&l)? + self.to_number_value(&r)?,
                ))
            }
            BinaryOp::Sub => Ok(JsValue::Number(
                self.to_number_value(left)? - self.to_number_value(right)?,
            )),
            BinaryOp::Mul => Ok(JsValue::Number(
                self.to_number_value(left)? * self.to_number_value(right)?,
            )),
            BinaryOp::Div => Ok(JsValue::Number(
                self.to_number_value(left)? / self.to_number_value(right)?,
            )),
            BinaryOp::Mod => Ok(JsValue::Number(
                self.to_number_value(left)? % self.to_number_value(right)?,
            )),
            BinaryOp::Pow => Ok(JsValue::Number(
                self.to_number_value(left)?
                    .powf(self.to_number_value(right)?),
            )),
            BinaryOp::EqEq => Ok(JsValue::Bool(self.abstract_eq(left, right)?)),
            BinaryOp::EqEqEq => Ok(JsValue::Bool(left.strict_eq(right))),
            BinaryOp::BangEq => Ok(JsValue::Bool(!self.abstract_eq(left, right)?)),
            BinaryOp::BangEqEq => Ok(JsValue::Bool(!left.strict_eq(right))),
            BinaryOp::Lt | BinaryOp::LtEq | BinaryOp::Gt | BinaryOp::GtEq => {
                let l = self.to_primitive(left, "number")?;
                let r = self.to_primitive(right, "number")?;
                let result = match (&l, &r) {
                    (JsValue::String(a), JsValue::String(b)) => match op {
                        BinaryOp::Lt => a < b,
                        BinaryOp::LtEq => a <= b,
                        BinaryOp::Gt => a > b,
                        _ => a >= b,
                    },
                    _ => {
                        let ln = self.to_number_value(&l)?;
                        let rn = self.to_number_value(&r)?;
                        match op {
                            BinaryOp::Lt => ln < rn,
                            BinaryOp::LtEq => ln <= rn,
                            BinaryOp::Gt => ln > rn,
                            _ => ln >= rn,
                        }
                    }
                };
                Ok(JsValue::Bool(result))
            }
            BinaryOp::BitAnd => Ok(JsValue::Number(
                (to_int32(self.to_number_value(left)?) & to_int32(self.to_number_value(right)?))
                    as f64,
            )),
            BinaryOp::BitOr => Ok(JsValue::Number(
                (to_int32(self.to_number_value(left)?) | to_int32(self.to_number_value(right)?))
                    as f64,
            )),
            BinaryOp::BitXor => Ok(JsValue::Number(
                (to_int32(self.to_number_value(left)?) ^ to_int32(self.to_number_value(right)?))
                    as f64,
            )),
            BinaryOp::Shl => Ok(JsValue::Number(
                (to_int32(self.to_number_value(left)?)
                    << (to_uint32(self.to_number_value(right)?) & 31)) as f64,
            )),
            BinaryOp::Shr => Ok(JsValue::Number(
                (to_int32(self.to_number_value(left)?)
                    >> (to_uint32(self.to_number_value(right)?) & 31)) as f64,
            )),
            BinaryOp::UShr => Ok(JsValue::Number(
                (to_uint32(self.to_number_value(left)?)
                    >> (to_uint32(self.to_number_value(right)?) & 31)) as f64,
            )),
            BinaryOp::In => {
                if !right.is_object() {
                    let key = self.to_js_string(left)?;
                    return Err(type_error(format!(
                        "Cannot use 'in' operator to search for '{key}' in {}",
                        right.type_of()
                    )));
                }
                let key = self.to_property_key(left)?;
                Ok(JsValue::Bool(self.has_property_key(right, &key)?))
            }
            BinaryOp::Instanceof => Ok(JsValue::Bool(self.instanceof_value(left, right)?)),
        }
    }

    fn instanceof_value(&mut self, left: &JsValue, right: &JsValue) -> FlowResult<bool> {
        if !right.is_object() || !self.is_callable(right) {
            return Err(type_error(
                "Right-hand side of 'instanceof' is not callable",
            ));
        }
        if !left.is_object() {
            return Ok(false);
        }
        if let Some(obj) = right.as_object() {
            if let Some(CallableData::Bound { target, .. }) = obj.callable() {
                return self.instanceof_value(left, &target);
            }
            if let Some(slot) = obj.proxy() {
                let target = slot.target.clone();
                return self.instanceof_value(left, &target);
            }
        }
        let prototype = self.get_property(right, "prototype")?;
        let Some(prototype_obj) = prototype.as_object() else {
            return Ok(false);
        };
        let prototype_obj = prototype_obj.clone();
        let mut current = self.get_prototype_of(left)?;
        let mut guard = 0;
        loop {
            guard += 1;
            if guard > 10_000 {
                return Ok(false);
            }
            if matches!(current, JsValue::Null) {
                return Ok(false);
            }
            if let Some(current_obj) = current.as_object() {
                if current_obj.same_object(&prototype_obj) {
                    return Ok(true);
                }
            }
            current = self.get_prototype_of(&current)?;
        }
    }

    /// Evaluate a parsed ES module in its own isolated scope,
    /// resolving imports against previously evaluated modules in
    /// `self.modules`. Returns the module namespace object.
    pub(crate) fn run_module(
        &mut self,
        module_url: &str,
        program: &Program,
        resolve: &dyn Fn(&str) -> Option<String>,
    ) -> VortexResult<JsObject> {
        if let Some(existing) = self.modules.get(module_url) {
            return Ok(existing.clone());
        }
        let exports = JsObject::null_prototype("Module");
        let module_env = Environment::new(Some(self.global_env.clone()));
        let saved_env = self.env.clone();
        let saved_this = self.this.clone();
        self.env = module_env.clone();
        self.this = JsValue::Undefined;

        let res = (|| -> FlowResult<()> {
            self.hoist_vars(&program.body, &module_env);
            for stmt in &program.body {
                match &stmt.kind {
                    StmtKind::Import { specifiers, source } => {
                        let target_url = resolve(source).ok_or_else(|| {
                            FlowError::Engine(VortexError::ReferenceError(format!(
                                "unresolved module specifier {source:?}"
                            )))
                        })?;
                        let target_ns =
                            self.modules.get(&target_url).cloned().ok_or_else(|| {
                                FlowError::Engine(VortexError::ReferenceError(format!(
                                    "module {target_url:?} has not been evaluated"
                                )))
                            })?;
                        for spec in specifiers {
                            match spec {
                                crate::ast::stmt::ImportSpecifier::Default { local } => {
                                    let val =
                                        target_ns.get_own("default").unwrap_or(JsValue::Undefined);
                                    module_env.define(local, val);
                                }
                                crate::ast::stmt::ImportSpecifier::Named { imported, local } => {
                                    let val =
                                        target_ns.get_own(imported).unwrap_or(JsValue::Undefined);
                                    module_env.define(local, val);
                                }
                                crate::ast::stmt::ImportSpecifier::Namespace { local } => {
                                    module_env.define(local, JsValue::Object(target_ns.clone()));
                                }
                            }
                        }
                    }
                    StmtKind::Export { declaration } => {
                        use crate::ast::stmt::ExportDeclaration;
                        match declaration {
                            ExportDeclaration::Default(expr) => {
                                let val = self.eval_expr(expr)?;
                                exports.set("default", val);
                            }
                            ExportDeclaration::Named(specs) => {
                                for spec in specs {
                                    let val =
                                        module_env.get(&spec.local).unwrap_or(JsValue::Undefined);
                                    exports.set(&spec.exported, val);
                                }
                            }
                            ExportDeclaration::AllFrom(source) => {
                                let target_url = resolve(source).ok_or_else(|| {
                                    FlowError::Engine(VortexError::ReferenceError(format!(
                                        "unresolved module specifier {source:?}"
                                    )))
                                })?;
                                let target_ns =
                                    self.modules.get(&target_url).cloned().ok_or_else(|| {
                                        FlowError::Engine(VortexError::ReferenceError(format!(
                                            "module {target_url:?} has not been evaluated"
                                        )))
                                    })?;
                                for key in target_ns.own_keys() {
                                    if key != "default" {
                                        if let Some(val) = target_ns.get_own(&key) {
                                            exports.set(&key, val);
                                        }
                                    }
                                }
                            }
                            ExportDeclaration::Decl(decl_kind) => {
                                let inner = Stmt {
                                    kind: (**decl_kind).clone(),
                                    span: stmt.span,
                                };
                                self.hoist_vars(std::slice::from_ref(&inner), &module_env);
                                let _ = self.exec_stmt(&inner)?;
                                let mut names = Vec::new();
                                match &**decl_kind {
                                    StmtKind::Var { declarations }
                                    | StmtKind::Let { declarations }
                                    | StmtKind::Const { declarations } => {
                                        for d in declarations {
                                            collect_pattern_names(&d.pattern, &mut names);
                                        }
                                    }
                                    StmtKind::FunctionDecl { name, .. }
                                    | StmtKind::ClassDecl { name, .. } => {
                                        names.push(name.clone());
                                    }
                                    _ => {}
                                }
                                for name in names {
                                    if let Some(val) = module_env.get(&name) {
                                        exports.set(&name, val);
                                    }
                                }
                            }
                        }
                    }
                    _ => {
                        let _ = self.exec_stmt(stmt)?;
                    }
                }
            }
            self.drain_microtasks()?;
            Ok(())
        })();

        self.env = saved_env;
        self.this = saved_this;
        res.map_err(|err| self.flow_to_engine_error(err))?;
        self.modules.insert(module_url.to_string(), exports.clone());
        Ok(exports)
    }

    /// Execute a full program, then drain microtasks and
    /// fire due timers before returning.
    pub fn run(&mut self, program: &Program) -> VortexResult<JsValue> {
        let result = self.run_inner(program);
        let drain = self.drain_microtasks();
        if result.is_ok() && drain.is_ok() {
            // A throwing timer callback is reported, not a
            // failure of the script that scheduled it
            // (review round 1); `pump_events` still ran
            // every other due callback.
            if let Err(err) = self.pump_events() {
                log::info!("timer callback failed: {err:?}");
            }
        }
        match (result, drain) {
            (Ok(value), Ok(())) => Ok(value),
            (Ok(_), Err(error)) => Err(error),
            (Err(error), Ok(())) => Err(error),
            (Err(error), Err(_)) => Err(error),
        }
    }

    fn run_inner(&mut self, program: &Program) -> VortexResult<JsValue> {
        let saved_env = self.env.clone();
        self.env = self.global_env.clone();
        self.hoist_vars(&program.body, &self.global_env.clone());
        let result = if self.exec_mode == ExecMode::Auto {
            match crate::vm::compiler::compile_script(&program.body) {
                Ok(chunk) if chunk.verify().is_ok() => {
                    let compiled = Rc::new(crate::vm::bytecode::CompiledFunction::new(chunk));
                    crate::vm::stack_vm::execute(
                        self,
                        &compiled,
                        crate::vm::stack_vm::FrameMode::Script,
                    )
                    .map(Flow::Normal)
                }
                _ => self.exec_stmts(&program.body),
            }
        } else {
            self.exec_stmts(&program.body)
        };
        self.env = saved_env;
        match result {
            Ok(Flow::Normal(value)) => Ok(value),
            Ok(Flow::Return(_)) => Err(VortexError::SyntaxError(
                "Illegal return statement".to_string(),
            )),
            Ok(Flow::Break(_) | Flow::Continue(_)) => Err(VortexError::SyntaxError(
                "illegal break or continue statement".to_string(),
            )),
            Err(error) => Err(self.flow_to_engine_error(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer;
    use crate::parser;

    fn eval(src: &str) -> JsValue {
        let tokens = lexer::lex(src);
        let program = parser::parse(&tokens).expect("parse failed");
        let mut interp = Interpreter::new();
        interp.run(&program).expect("eval failed")
    }

    fn eval_console(src: &str) -> Vec<String> {
        let tokens = lexer::lex(src);
        let program = parser::parse(&tokens).expect("parse failed");
        let mut interp = Interpreter::new();
        interp.run(&program).expect("eval failed");
        interp.console_out
    }

    #[test]
    fn test_number_literal() {
        assert!(matches!(eval("42"), JsValue::Number(n) if n == 42.0));
    }

    #[test]
    fn test_string_literal() {
        assert!(matches!(eval(r#""hello""#), JsValue::String(s) if s == "hello"));
    }

    #[test]
    fn test_bool_literal() {
        assert!(matches!(eval("true"), JsValue::Bool(true)));
    }

    #[test]
    fn test_binary_add() {
        assert!(matches!(eval("1 + 2"), JsValue::Number(n) if n == 3.0));
    }

    #[test]
    fn test_binary_mul() {
        assert!(matches!(eval("3 * 4"), JsValue::Number(n) if n == 12.0));
    }

    #[test]
    fn test_string_concat() {
        assert!(matches!(eval(r#""a" + "b""#), JsValue::String(s) if s == "ab"));
    }

    #[test]
    fn test_unary_neg() {
        assert!(matches!(eval("-5"), JsValue::Number(n) if n == -5.0));
    }

    #[test]
    fn test_logical_and() {
        assert!(matches!(eval("true && 42"), JsValue::Number(n) if n == 42.0));
        assert!(matches!(eval("false && 42"), JsValue::Bool(false)));
    }

    #[test]
    fn test_console_log() {
        let out = eval_console(r#"console.log("hello world")"#);
        assert_eq!(out, vec!["hello world"]);
    }

    #[test]
    fn test_var_declaration() {
        let result = eval("var x = 10; x");
        assert!(matches!(result, JsValue::Number(n) if n == 10.0));
    }

    #[test]
    fn test_if_statement() {
        let result = eval("var x; if (true) { x = 1; } else { x = 2; } x");
        assert!(matches!(result, JsValue::Number(n) if n == 1.0));
    }

    #[test]
    fn test_closure_captures_variable_by_reference() {
        // The closure observes the assignment made after its
        // creation (capture-by-reference, not by copy).
        let result = eval("var n = 1; function read() { return n; } n = 42; read()");
        assert!(matches!(result, JsValue::Number(v) if v == 42.0));
    }

    #[test]
    fn test_class_inheritance_and_super() {
        let result = eval(
            "class A { constructor(v) { this.v = v; } get() { return this.v; } } \
             class B extends A { constructor(v) { super(v + 1); } get() { return super.get() * 2; } } \
             new B(20).get()",
        );
        assert!(matches!(result, JsValue::Number(v) if v == 42.0));
    }

    #[test]
    fn test_async_await_microtask_ordering() {
        let tokens = lexer::lex(
            "var order = ''; \
             async function f() { order += 'a'; await 1; order += 'c'; } \
             f(); order += 'b';",
        );
        let program = parser::parse(&tokens).expect("parse failed");
        let mut interp = Interpreter::new();
        interp.run(&program).expect("run failed");
        // Synchronous code (`a`, `b`) precedes the awaited
        // continuation (`c`), which ran during the drain.
        assert_eq!(
            interp.global_value("order"),
            Some(JsValue::String("abc".into()))
        );
    }

    #[test]
    fn test_proxy_trap_invocation() {
        let result = eval(
            "var p = new Proxy({ n: 20 }, { get: function (t, k) { return t[k] + 22; } }); p.n",
        );
        assert!(matches!(result, JsValue::Number(v) if v == 42.0));
    }

    #[test]
    fn test_caught_engine_error_has_error_data_tag() {
        // Engine-raised errors are built by `make_error`, which
        // must mark them with [[ErrorData]] so the tag lookup
        // reports "Error" (native error instances already do).
        let result = eval("try { null.x; } catch (e) { Object.prototype.toString.call(e); }");
        assert_eq!(result, JsValue::String("[object Error]".to_string()));
        let result = eval("try { null.x; } catch (e) { e instanceof TypeError; }");
        assert_eq!(result, JsValue::Bool(true));
    }

    #[test]
    fn test_symbol_primitive_sloppy_write_yields_rhs() {
        // Sloppy-mode writes to a Symbol primitive are ignored
        // (like number/string/boolean primitives) and the
        // assignment expression yields the RHS, not a TypeError.
        let result = eval("var s = Symbol(); s.foo = 1");
        assert!(matches!(result, JsValue::Number(v) if v == 1.0));
    }
}
