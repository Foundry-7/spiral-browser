//! Spiral-owned WebAssembly embedding trait and its interim
//! `wasmi` backend (M2-16, ADR 0015).
//!
//! The trait is deliberately small — instantiate modules, call
//! exports with numeric/`externref` values, and round-trip host
//! objects through `externref` — so a Wasmtime backend can replace
//! `wasmi` later without changing callers. MVP + SIMD suffices at
//! launch; Wasm GC and exception handling are not required yet
//! (see ADR 0015 for the re-gate conditions).
//!
//! Safety posture (see ADR 0015 for the full discussion):
//! - The backend is an interpreter, not a JIT: there is no
//!   guest-code speculation surface of the Spectre class, and no
//!   `unsafe` code in this crate.
//! - Guests get no ambient host functions: the linker exposes
//!   exactly one import (`spiral.echo_ref`), defined below.
//! - Execution is bounded by fuel and store limits (memory, table
//!   elements, instances) installed per engine; module size is
//!   checked before parsing.

use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use thiserror::Error;

/// Errors from the Wasm embedding layer.
#[derive(Debug, Error)]
pub enum WasmError {
    /// Module validation/parsing failed.
    #[error("wasm module error: {0}")]
    Module(String),
    /// Instantiation failed (including limit refusals).
    #[error("wasm instantiation error: {0}")]
    Instantiate(String),
    /// A call trapped or otherwise failed.
    #[error("wasm call error: {0}")]
    Call(String),
    /// The call ran out of fuel.
    #[error("wasm fuel exhausted")]
    FuelExhausted,
    /// A configured limit refused the operation.
    #[error("wasm limit exceeded: {0}")]
    LimitExceeded(String),
    /// No instance with this id exists in the engine.
    #[error("unknown wasm instance {0}")]
    UnknownInstance(usize),
    /// The instance exports no function with this name.
    #[error("unknown wasm function {0}")]
    UnknownFunction(String),
    /// A value of the wrong kind crossed the boundary.
    #[error("wasm type mismatch: {0}")]
    TypeMismatch(String),
    /// An `externref` handle is unknown to this engine.
    #[error("unknown wasm externref: {0}")]
    ExternRef(String),
}

/// Resource bounds for one [`WasmiEngine`] (and, by construction,
/// for every instance it creates).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasmLimits {
    /// Fuel granted to each call. `None` leaves fuel metering off
    /// (not recommended for untrusted guests).
    pub fuel_per_call: Option<u64>,
    /// Maximum bytes per linear memory (wasmi `StoreLimits`
    /// semantics are per-memory, not a store total; cumulative
    /// exposure is this bound times the memory count caps).
    pub max_memory_bytes: usize,
    /// Maximum elements per table (per-table, as above).
    pub max_table_elements: usize,
    /// Maximum instances in the store.
    pub max_instances: usize,
    /// Maximum accepted module byte length, checked before parsing.
    pub max_module_bytes: usize,
}

impl Default for WasmLimits {
    fn default() -> Self {
        Self {
            fuel_per_call: Some(10_000_000),
            max_memory_bytes: 64 * 1024 * 1024,
            max_table_elements: 100_000,
            max_instances: 1_000,
            max_module_bytes: 10 * 1024 * 1024,
        }
    }
}

/// A value crossing the JS/host ↔ Wasm boundary.
#[derive(Clone)]
pub enum WasmValue {
    /// `i32`
    I32(i32),
    /// `i64`
    I64(i64),
    /// `f32`
    F32(f32),
    /// `f64`
    F64(f64),
    /// An opaque host object reference. Guests can only pass it
    /// around and hand it back to host imports.
    ExternRef(ExternRefHandle),
}

impl fmt::Debug for WasmValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::I32(v) => write!(f, "I32({v})"),
            Self::I64(v) => write!(f, "I64({v})"),
            Self::F32(v) => write!(f, "F32({v})"),
            Self::F64(v) => write!(f, "F64({v})"),
            Self::ExternRef(h) => write!(f, "ExternRef({h:?})"),
        }
    }
}

/// Process-unique handle id source. Ids are global across
/// engines (not per-engine counters), so a handle minted by one
/// engine can never collide with a handle minted by another —
/// the per-engine side tables key on these ids.
static NEXT_EXTERNREF_ID: AtomicUsize = AtomicUsize::new(0);

/// An opaque handle to a host payload registered with an engine.
///
/// Handle ids are process-globally unique, so a handle minted by
/// one engine resolves no payload in another and is rejected at
/// its call boundary (never silently confused with a local one).
#[derive(Clone)]
pub struct ExternRefHandle {
    id: usize,
    inner: wasmi::ExternRef,
}

impl fmt::Debug for ExternRefHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ExternRefHandle({})", self.id)
    }
}

/// Spiral-owned engine trait. Implementations may be swapped
/// (wasmi today, Wasmtime when ADR 0015's re-gate conditions fire)
/// without changing callers.
pub trait WasmEngine: Send {
    /// Parse, validate, and instantiate `bytes` (a wasm binary, or
    /// WAT text when the backend's `wat` feature is enabled).
    ///
    /// # Errors
    ///
    /// Returns [`WasmError::LimitExceeded`] before parsing when the
    /// module exceeds the configured size, [`WasmError::Module`]
    /// when validation fails, and [`WasmError::Instantiate`] when
    /// instantiation (including any start function) fails.
    fn instantiate(&mut self, bytes: &[u8]) -> Result<usize, WasmError>;

    /// Call an exported function by name.
    ///
    /// # Errors
    ///
    /// Returns [`WasmError::UnknownInstance`] /
    /// [`WasmError::UnknownFunction`] for bad ids/names,
    /// [`WasmError::FuelExhausted`] when the per-call fuel runs
    /// out, and [`WasmError::Call`] for traps and type mismatches.
    fn call(
        &mut self,
        instance: usize,
        name: &str,
        args: &[WasmValue],
    ) -> Result<Vec<WasmValue>, WasmError>;

    /// Register a host payload and mint its `externref` handle.
    ///
    /// # Errors
    ///
    /// Returns [`WasmError::ExternRef`] if the engine cannot
    /// allocate the reference.
    fn externref_new(
        &mut self,
        payload: Arc<dyn Any + Send + Sync>,
    ) -> Result<ExternRefHandle, WasmError>;

    /// Recover the payload registered for `handle`, if this engine
    /// minted it.
    fn externref_payload(&self, handle: &ExternRefHandle) -> Option<Arc<dyn Any + Send + Sync>>;
}

/// `wasmi` backend for [`WasmEngine`].
///
/// One `wasmi::Store` per engine: instances share it. The
/// memory/table caps are per-memory/per-table (wasmi
/// `StoreLimits` semantics), with instance/table/memory counts
/// cumulative across the engine's instances; fuel is granted
/// fresh per call.
pub struct WasmiEngine {
    engine: wasmi::Engine,
    store: wasmi::Store<wasmi::StoreLimits>,
    instances: Vec<wasmi::Instance>,
    handles: Vec<ExternRefHandle>,
    payloads: HashMap<usize, Arc<dyn Any + Send + Sync>>,
    limits: WasmLimits,
}

impl WasmiEngine {
    /// Create an engine with the given limits.
    ///
    /// # Errors
    ///
    /// Returns [`WasmError::Instantiate`] if the backend engine
    /// cannot be constructed with the requested configuration.
    pub fn new(limits: WasmLimits) -> Result<Self, WasmError> {
        let mut config = wasmi::Config::default();
        config.consume_fuel(limits.fuel_per_call.is_some());
        config.wasm_simd(true);
        let engine = wasmi::Engine::new(&config);
        let store_limits = wasmi::StoreLimitsBuilder::new()
            .memory_size(limits.max_memory_bytes)
            .table_elements(limits.max_table_elements)
            .instances(limits.max_instances)
            .trap_on_grow_failure(true)
            .build();
        let mut store = wasmi::Store::new(&engine, store_limits);
        store.limiter(|data: &mut wasmi::StoreLimits| data);
        Ok(Self {
            engine,
            store,
            instances: Vec::new(),
            handles: Vec::new(),
            payloads: HashMap::new(),
            limits,
        })
    }
}

impl WasmEngine for WasmiEngine {
    fn instantiate(&mut self, bytes: &[u8]) -> Result<usize, WasmError> {
        if bytes.len() > self.limits.max_module_bytes {
            return Err(WasmError::LimitExceeded(format!(
                "module of {} bytes exceeds limit {}",
                bytes.len(),
                self.limits.max_module_bytes
            )));
        }
        let module = wasmi::Module::new(&self.engine, bytes)
            .map_err(|e| WasmError::Module(e.to_string()))?;
        let mut linker = wasmi::Linker::new(&self.engine);
        // The sole host import: identity on externref. It exists so
        // guests can round-trip host objects; it computes nothing
        // and exposes no host state.
        linker
            .func_wrap(
                "spiral",
                "echo_ref",
                |_caller: wasmi::Caller<'_, wasmi::StoreLimits>,
                 value: wasmi::Nullable<wasmi::ExternRef>|
                 -> wasmi::Nullable<wasmi::ExternRef> { value },
            )
            .map_err(|e| WasmError::Instantiate(format!("linker: {e}")))?;
        let instance = linker
            .instantiate_and_start(&mut self.store, &module)
            .map_err(|e| WasmError::Instantiate(e.to_string()))?;
        self.instances.push(instance);
        Ok(self.instances.len() - 1)
    }

    fn call(
        &mut self,
        instance: usize,
        name: &str,
        args: &[WasmValue],
    ) -> Result<Vec<WasmValue>, WasmError> {
        let instance = self
            .instances
            .get(instance)
            .copied()
            .ok_or(WasmError::UnknownInstance(instance))?;
        let func = instance
            .get_func(&self.store, name)
            .ok_or_else(|| WasmError::UnknownFunction(name.to_string()))?;
        let ty = func.ty(&self.store);
        if ty.params().len() != args.len() {
            return Err(WasmError::TypeMismatch(format!(
                "{name} expects {} arguments, got {}",
                ty.params().len(),
                args.len()
            )));
        }
        let mut inputs: Vec<wasmi::Val> = Vec::with_capacity(args.len());
        for (index, arg) in args.iter().enumerate() {
            inputs.push(self.to_val(arg, index)?);
        }
        let mut outputs = vec![wasmi::Val::I32(0); ty.results().len()];
        if let Some(fuel) = self.limits.fuel_per_call {
            self.store
                .set_fuel(fuel)
                .map_err(|e| WasmError::Call(format!("set_fuel: {e}")))?;
        }
        let result = func.call(&mut self.store, &inputs, &mut outputs);
        if let Err(e) = result {
            if self.limits.fuel_per_call.is_some() && matches!(self.store.get_fuel(), Ok(0)) {
                return Err(WasmError::FuelExhausted);
            }
            return Err(WasmError::Call(e.to_string()));
        }
        let mut values = Vec::with_capacity(outputs.len());
        for (index, value) in outputs.iter().enumerate() {
            values.push(self.value_from_wasmi(value, index)?);
        }
        Ok(values)
    }

    fn externref_new(
        &mut self,
        payload: Arc<dyn Any + Send + Sync>,
    ) -> Result<ExternRefHandle, WasmError> {
        // The wasmi-side payload is the handle id; the real host
        // object lives in `self.payloads`, keyed by the same id.
        // Ids come from a process-global counter, so a handle
        // minted by another engine can never collide with a
        // local one. Guests can only hold and return the ref.
        let id = NEXT_EXTERNREF_ID.fetch_add(1, Ordering::Relaxed);
        let inner = wasmi::ExternRef::new(&mut self.store, id);
        let handle = ExternRefHandle { id, inner };
        self.handles.push(handle.clone());
        self.payloads.insert(id, payload);
        Ok(handle)
    }

    fn externref_payload(&self, handle: &ExternRefHandle) -> Option<Arc<dyn Any + Send + Sync>> {
        // Only handles this engine minted resolve a payload; a
        // foreign handle's process-unique id is absent here.
        if !self.handles.iter().any(|h| h.id == handle.id) {
            return None;
        }
        self.payloads.get(&handle.id).cloned()
    }
}

impl WasmiEngine {
    fn to_val(&self, value: &WasmValue, index: usize) -> Result<wasmi::Val, WasmError> {
        Ok(match value {
            WasmValue::I32(v) => wasmi::Val::I32(*v),
            WasmValue::I64(v) => wasmi::Val::I64(*v),
            WasmValue::F32(v) => wasmi::Val::F32(wasmi::F32::from_float(*v)),
            WasmValue::F64(v) => wasmi::Val::F64(wasmi::F64::from_float(*v)),
            WasmValue::ExternRef(handle) => {
                if !self.handles.iter().any(|h| h.id == handle.id) {
                    return Err(WasmError::ExternRef(format!(
                        "argument {index}: handle {} was not minted by this engine",
                        handle.id
                    )));
                }
                wasmi::Val::ExternRef(wasmi::Nullable::Val(handle.inner))
            }
        })
    }

    fn value_from_wasmi(&self, value: &wasmi::Val, index: usize) -> Result<WasmValue, WasmError> {
        Ok(match value {
            wasmi::Val::I32(v) => WasmValue::I32(*v),
            wasmi::Val::I64(v) => WasmValue::I64(*v),
            wasmi::Val::F32(v) => WasmValue::F32(v.to_float()),
            wasmi::Val::F64(v) => WasmValue::F64(v.to_float()),
            wasmi::Val::ExternRef(nullable) => {
                // Only host-minted references can exist (guests
                // cannot fabricate externrefs); the wasmi-side
                // payload is our side-table index, recovered via
                // the reference's host data.
                let Some(reference) = nullable.val() else {
                    return Err(WasmError::TypeMismatch(format!(
                        "result {index}: null externref is not modelled"
                    )));
                };
                let id = reference
                    .data::<wasmi::StoreLimits>(&self.store)
                    .downcast_ref::<usize>()
                    .copied()
                    .ok_or_else(|| {
                        WasmError::ExternRef(format!(
                            "result {index}: externref payload is not an index"
                        ))
                    })?;
                let handle = self.handles.iter().find(|h| h.id == id).ok_or_else(|| {
                    WasmError::ExternRef(format!(
                        "result {index}: externref was not minted by this engine"
                    ))
                })?;
                WasmValue::ExternRef(handle.clone())
            }
            wasmi::Val::FuncRef(_) => {
                return Err(WasmError::TypeMismatch(format!(
                    "result {index}: funcref values are not modelled"
                )));
            }
            wasmi::Val::V128(_) => {
                // SIMD values are not modelled in the trait yet;
                // report the mismatch plainly rather than
                // silently truncating lanes.
                return Err(WasmError::TypeMismatch(format!(
                    "result {index}: v128 values are not modelled yet"
                )));
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::lex;
    use crate::parser::parse;
    use crate::value::JsValue;
    use crate::vm::interpreter::{FlowError, Interpreter};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Instant;

    const NUMERIC_WAT: &str = r#"
(module
  (func (export "add") (param i32 i32) (result i32)
    local.get 0 local.get 1 i32.add)
  (func (export "fib") (param i32) (result i32)
    (local $a i32) (local $b i32) (local $i i32) (local $t i32)
    i32.const 1 local.set $b
    (block $done (loop $loop
      local.get $i local.get 0 i32.ge_s br_if $done
      local.get $b local.set $t
      local.get $a local.get $b i32.add local.set $b
      local.get $t local.set $a
      local.get $i i32.const 1 i32.add local.set $i
      br $loop))
    local.get $a)
  (memory (export "memory") 1 2)
  (func (export "grow_one_page") (result i32)
    i32.const 1 memory.grow))
"#;

    const EXTERNREF_WAT: &str = r#"
(module
  (import "spiral" "echo_ref" (func $echo (param externref) (result externref)))
  (func (export "identity") (param externref) (result externref)
    local.get 0 call $echo))
"#;

    fn default_engine() -> WasmiEngine {
        WasmiEngine::new(WasmLimits::default()).expect("engine")
    }

    #[test]
    fn numeric_kernel_calls_from_host() {
        let mut engine = default_engine();
        let instance = engine
            .instantiate(NUMERIC_WAT.as_bytes())
            .expect("instantiate");
        let result = engine
            .call(instance, "add", &[WasmValue::I32(20), WasmValue::I32(22)])
            .expect("add");
        assert_eq!(result.len(), 1);
        assert!(matches!(result[0], WasmValue::I32(42)), "{result:?}");
        let result = engine
            .call(instance, "fib", &[WasmValue::I32(20)])
            .expect("fib");
        assert!(matches!(result[0], WasmValue::I32(6765)), "{result:?}");
    }

    #[test]
    fn externref_round_trips_through_guest_and_host_echo() {
        let mut engine = default_engine();
        let instance = engine
            .instantiate(EXTERNREF_WAT.as_bytes())
            .expect("instantiate");
        let payload: Arc<dyn Any + Send + Sync> = Arc::new("héllo externref".to_string());
        let handle = engine.externref_new(payload.clone()).expect("externref");
        let result = engine
            .call(
                instance,
                "identity",
                &[WasmValue::ExternRef(handle.clone())],
            )
            .expect("identity");
        assert_eq!(result.len(), 1);
        let WasmValue::ExternRef(returned) = &result[0] else {
            panic!("expected externref result, got {result:?}");
        };
        let recovered = engine
            .externref_payload(returned)
            .expect("payload registered")
            .downcast::<String>()
            .expect("payload is the String we registered");
        assert_eq!(*recovered, "héllo externref");
        // Handles from another engine are rejected, never
        // confused — including the colliding-first-handle case
        // (each engine's first payload): ids are
        // process-unique, so neither engine resolves the other's.
        let mut other = default_engine();
        let foreign = other
            .externref_new(Arc::new("foreign".to_string()))
            .expect("foreign payload");
        let other_instance = other
            .instantiate(EXTERNREF_WAT.as_bytes())
            .expect("other instantiate");
        assert!(other.externref_payload(&handle).is_none());
        assert!(engine.externref_payload(&foreign).is_none());
        assert!(matches!(
            engine.call(instance, "identity", &[WasmValue::ExternRef(foreign)]),
            Err(WasmError::ExternRef(_))
        ));
        assert!(matches!(
            other.call(other_instance, "identity", &[WasmValue::ExternRef(handle)]),
            Err(WasmError::ExternRef(_))
        ));
    }

    #[test]
    fn fuel_exhaustion_is_a_typed_error_not_a_hang() {
        let limits = WasmLimits {
            fuel_per_call: Some(1_000),
            ..WasmLimits::default()
        };
        let mut engine = WasmiEngine::new(limits).expect("engine");
        let instance = engine
            .instantiate(NUMERIC_WAT.as_bytes())
            .expect("instantiate");
        let result = engine.call(instance, "fib", &[WasmValue::I32(1_000_000)]);
        assert!(
            matches!(result, Err(WasmError::FuelExhausted)),
            "expected fuel exhaustion, got {result:?}"
        );
    }

    #[test]
    fn memory_limit_refuses_growth() {
        let limits = WasmLimits {
            max_memory_bytes: 64 * 1024,
            ..WasmLimits::default()
        };
        let mut engine = WasmiEngine::new(limits).expect("engine");
        let instance = engine
            .instantiate(NUMERIC_WAT.as_bytes())
            .expect("instantiate");
        // The module already holds its one permitted page;
        // growing by another must fail under the store limit.
        let result = engine.call(instance, "grow_one_page", &[]);
        assert!(
            result.is_err(),
            "growth past the limit must fail: {result:?}"
        );
    }

    #[test]
    fn module_size_limit_and_bad_calls_are_typed_errors() {
        let limits = WasmLimits {
            max_module_bytes: 16,
            ..WasmLimits::default()
        };
        let mut engine = WasmiEngine::new(limits).expect("engine");
        assert!(matches!(
            engine.instantiate(NUMERIC_WAT.as_bytes()),
            Err(WasmError::LimitExceeded(_))
        ));
        let mut engine = default_engine();
        let instance = engine
            .instantiate(NUMERIC_WAT.as_bytes())
            .expect("instantiate");
        assert!(matches!(
            engine.call(instance, "nope", &[]),
            Err(WasmError::UnknownFunction(_))
        ));
        assert!(matches!(
            engine.call(99, "add", &[WasmValue::I32(1), WasmValue::I32(2)]),
            Err(WasmError::UnknownInstance(99))
        ));
        assert!(matches!(
            engine.call(instance, "add", &[WasmValue::I32(1)]),
            Err(WasmError::TypeMismatch(_))
        ));
    }

    fn eval_with_wasm(engine: Rc<RefCell<WasmiEngine>>, instance: usize, script: &str) -> JsValue {
        let mut interp = Interpreter::new();
        let add_engine = engine.clone();
        let wasm_add =
            interp.make_native("wasm_add", 2, move |_interp, _this, args, _new_target| {
                let num = |i: usize| match args.get(i) {
                    Some(JsValue::Number(n)) if n.fract() == 0.0 => Ok(*n as i32),
                    _ => Err(FlowError::Engine(crate::error::VortexError::TypeError(
                        format!("wasm_add argument {i} must be an integer"),
                    ))),
                };
                let a = num(0)?;
                let b = num(1)?;
                let mut engine = add_engine.borrow_mut();
                match engine.call(instance, "add", &[WasmValue::I32(a), WasmValue::I32(b)]) {
                    Ok(values) => match values.first() {
                        Some(WasmValue::I32(v)) => Ok(JsValue::Number(f64::from(*v))),
                        other => Err(FlowError::Engine(crate::error::VortexError::TypeError(
                            format!("wasm_add unexpected result {other:?}"),
                        ))),
                    },
                    Err(e) => Err(FlowError::Engine(crate::error::VortexError::TypeError(
                        e.to_string(),
                    ))),
                }
            });
        interp.define_global("wasm_add", wasm_add);
        let echo_engine = engine.clone();
        let wasm_echo = interp.make_native(
            "wasm_echo_label",
            1,
            move |_interp, _this, args, _new_target| {
                let label = match args.first() {
                    Some(JsValue::Object(obj)) => match obj.get("label") {
                        Some(JsValue::String(s)) => s,
                        _ => {
                            return Err(FlowError::Engine(crate::error::VortexError::TypeError(
                                "wasm_echo_label expects {label: string}".to_string(),
                            )));
                        }
                    },
                    _ => {
                        return Err(FlowError::Engine(crate::error::VortexError::TypeError(
                            "wasm_echo_label expects an object".to_string(),
                        )));
                    }
                };
                let mut engine = echo_engine.borrow_mut();
                let payload: Arc<dyn Any + Send + Sync> = Arc::new(label);
                let handle = engine.externref_new(payload).map_err(|e| {
                    FlowError::Engine(crate::error::VortexError::TypeError(e.to_string()))
                })?;
                let result = engine
                    .call(instance, "identity", &[WasmValue::ExternRef(handle)])
                    .map_err(|e| {
                        FlowError::Engine(crate::error::VortexError::TypeError(e.to_string()))
                    })?;
                match result.first() {
                    Some(WasmValue::ExternRef(returned)) => {
                        match engine.externref_payload(returned) {
                            Some(payload) => match payload.downcast::<String>() {
                                Ok(text) => Ok(JsValue::String((*text).clone())),
                                Err(_) => {
                                    Err(FlowError::Engine(crate::error::VortexError::TypeError(
                                        "wasm_echo_label payload was not a string".to_string(),
                                    )))
                                }
                            },
                            None => Err(FlowError::Engine(crate::error::VortexError::TypeError(
                                "wasm_echo_label lost its payload".to_string(),
                            ))),
                        }
                    }
                    other => Err(FlowError::Engine(crate::error::VortexError::TypeError(
                        format!("wasm_echo_label unexpected result {other:?}"),
                    ))),
                }
            },
        );
        interp.define_global("wasm_echo_label", wasm_echo);
        let tokens = lex(script);
        let program = parse(&tokens).expect("script parses");
        interp.run(&program).expect("script runs")
    }

    #[test]
    fn js_to_wasm_numeric_and_externref_interop() {
        let mut engine = default_engine();
        let numeric = engine.instantiate(NUMERIC_WAT.as_bytes()).expect("numeric");
        let shared = Rc::new(RefCell::new(engine));
        let result = eval_with_wasm(shared.clone(), numeric, "wasm_add(20, 22)");
        assert_eq!(result, JsValue::Number(42.0));

        let mut engine = shared.borrow_mut();
        let extern_instance = engine
            .instantiate(EXTERNREF_WAT.as_bytes())
            .expect("externref module");
        drop(engine);
        let result = eval_with_wasm(
            shared,
            extern_instance,
            "wasm_echo_label({ label: 'héllo wasm' })",
        );
        assert_eq!(result, JsValue::String("héllo wasm".to_string()));
    }

    /// Timing probe for ADR 0015 (ignored; run with `--ignored`):
    /// wasmi `fib` kernel vs the same recurrence in Vortex JS.
    #[test]
    #[ignore = "timing measurement; run with --ignored --nocapture"]
    fn wasm_kernel_timing() {
        let mut engine = default_engine();
        let instance = engine
            .instantiate(NUMERIC_WAT.as_bytes())
            .expect("instantiate");
        let start = Instant::now();
        let result = engine
            .call(instance, "fib", &[WasmValue::I32(30)])
            .expect("wasm fib");
        let wasm_elapsed = start.elapsed();
        assert!(matches!(result[0], WasmValue::I32(832040)), "{result:?}");
        let mut interp = Interpreter::new();
        let tokens = lex("function fib(n) { var a = 0; var b = 1; var i = 0; while (i < n) { var t = b; b = a + b; a = t; i++; } return a; } fib(30)");
        let program = parse(&tokens).expect("parse");
        let start = Instant::now();
        let _ = interp.run(&program).expect("js fib");
        let js_elapsed = start.elapsed();
        println!("TIMING wasmi fib(30)={wasm_elapsed:?} vortex-js fib(30)={js_elapsed:?}");
    }
}
