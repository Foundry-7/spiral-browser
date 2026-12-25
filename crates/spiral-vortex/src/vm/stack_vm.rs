//! Stack-machine executor for compiled chunks (M2-06).
//!
//! The VM executes one [`CompiledFunction`] at a time with a
//! value stack and name-based environment access delegated to
//! the tree-walking [`Interpreter`] (loads, stores, calls,
//! property access, construction, object/array creation).
//! Delegating keeps semantics — closures over shared `Rc`
//! environments, Proxy traps, `this` resolution, class
//! construction — identical to the tree-walker by
//! construction, while control flow and expression evaluation
//! run on bytecode. Constructs the compiler rejects never
//! reach here: the caller falls back to the tree-walker for
//! the whole unit (see `compiler` module docs).
//!
//! Per-site feedback (execution counts, inline-cache
//! hits/misses) lives in the [`CompiledFunction`] and persists
//! across calls through the interpreter's compile cache.
//! `GetProp` sites cache the last own-data value with its
//! holder identity and key, validated against the holder's
//! current own descriptor before use.
//!
//! [`MaterializedFrame`] snapshots (instruction index, stack,
//! environment, `this`) at frame-materialisation points — the
//! deopt/JIT seam: a future baseline JIT (M2-15) resumes from
//! exactly this state.
//!
//! Local slots (M2-15): slot ops read/write the frame array in
//! [`VmFrame::slots`] instead of the environment hashmaps.
//! Unit-scope slots initialise from the var-scope environment
//! at frame entry, flush back at materialisation points
//! (`Materialize` ops, which the compiler emits before calls,
//! construction, and closure creation) and at frame exit, and
//! reload after calls so callee mutations through the shared
//! environment are visible again. Block slots stay in the
//! frame array for the whole execution.

use crate::error::VortexResult;
use crate::lexer;
use crate::parser;
use crate::value::JsValue;
use crate::vm::bytecode::{CompiledFunction, Const, Op};
use crate::vm::interpreter::{type_error_pub, Environment, ExecMode, FlowError, Interpreter};
use std::rc::Rc;

/// A snapshot of a VM frame, usable as a deopt resume point.
#[derive(Debug, Clone)]
pub struct MaterializedFrame {
    /// Name of the executing chunk.
    pub chunk_name: String,
    /// Next instruction to execute.
    pub ip: usize,
    /// Value stack snapshot (bottom first).
    pub stack: Vec<JsValue>,
    /// Environment at snapshot time.
    pub env: Environment,
    /// `this` at snapshot time.
    pub this_value: JsValue,
    /// Script-completion slot contents at snapshot time.
    pub last_result: JsValue,
    /// Local-slot array contents at snapshot time (M2-15).
    pub slots: Vec<JsValue>,
    /// Per-slot dirty flags at snapshot time (M2-15): slots
    /// written since their last environment flush.
    pub dirty: Vec<bool>,
}

/// Runtime frame for one chunk execution.
pub struct VmFrame {
    /// Next instruction index.
    pub ip: usize,
    /// Value stack.
    pub stack: Vec<JsValue>,
    /// Local-slot array, one entry per `Chunk::locals` (M2-15).
    pub slots: Vec<JsValue>,
    /// Per-slot dirty flags: set on slot stores/defines, cleared
    /// when the slot flushes to or reloads from `var_env`.
    pub dirty: Vec<bool>,
    /// Var-scope environment unit slots flush to / reload from.
    pub var_env: Environment,
    /// Script completion slot (last expression-statement value).
    pub last_result: JsValue,
    /// Saved environments for nested blocks (outermost last).
    pub env_stack: Vec<Environment>,
    /// Environment to restore when the frame finishes.
    pub base_env: Environment,
    /// Materialisation points hit so far in this frame.
    pub materializations: u64,
}

impl VmFrame {
    /// Snapshot this frame as a deopt resume point.
    pub fn materialize(
        &self,
        chunk_name: &str,
        env: &Environment,
        this: &JsValue,
    ) -> MaterializedFrame {
        MaterializedFrame {
            chunk_name: chunk_name.to_string(),
            ip: self.ip,
            stack: self.stack.clone(),
            env: env.clone(),
            this_value: this.clone(),
            last_result: self.last_result.clone(),
            slots: self.slots.clone(),
            dirty: self.dirty.clone(),
        }
    }
}

/// Whether a chunk runs as a script (completion value is the
/// result) or a function (explicit `return` or `undefined`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameMode {
    /// Top-level script execution.
    Script,
    /// Function-body execution.
    Function,
}

fn const_to_value(constant: &Const) -> JsValue {
    match constant {
        Const::Num(n) => JsValue::Number(*n),
        Const::Str(s) => JsValue::String(s.clone()),
        Const::Bool(b) => JsValue::Bool(*b),
        Const::Null => JsValue::Null,
        Const::Undef => JsValue::Undefined,
    }
}

fn const_name(chunk_constants: &[Const], index: u32) -> &str {
    match chunk_constants.get(index as usize) {
        Some(Const::Str(s)) => s.as_str(),
        _ => "",
    }
}

/// Execute a compiled chunk on `interp`. The interpreter's
/// current environment/`this` at entry define the frame's base
/// state; both are restored on every exit path (including
/// errors and block jumps — frame exit always reinstates the
/// base environment).
pub(crate) fn execute(
    interp: &mut Interpreter,
    compiled: &Rc<CompiledFunction>,
    mode: FrameMode,
) -> Result<JsValue, FlowError> {
    let var_env = interp.env.var_scope_env();
    // Unit slots initialise from the var-scope environment
    // (parameters and hoisted vars are already bound there);
    // block slots start undefined and are defined by their
    // `DefineLocal` before any load the compiler resolved.
    let mut slots = vec![JsValue::Undefined; compiled.chunk.locals.len()];
    for (index, local) in compiled.chunk.locals.iter().enumerate() {
        if local.unit_scope {
            if let Some(value) = var_env.get_own_local(&local.name) {
                slots[index] = value;
            }
        }
    }
    let mut frame = VmFrame {
        ip: 0,
        stack: Vec::new(),
        dirty: vec![false; slots.len()],
        slots,
        var_env,
        last_result: JsValue::Undefined,
        env_stack: Vec::new(),
        base_env: interp.env.clone(),
        materializations: 0,
    };
    let result = execute_inner(interp, compiled, &mut frame, mode);
    // Frame exit is a materialisation point on every path
    // (including errors): script globals and captured function
    // environments must observe the final slot values.
    interp.flush_local_slots_vm(
        &frame.var_env,
        &compiled.chunk.locals,
        &frame.slots,
        &mut frame.dirty,
    );
    interp.env = frame.base_env.clone();
    result
}

fn pop_n(stack: &mut Vec<JsValue>, n: usize) -> Vec<JsValue> {
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(stack.pop().unwrap_or(JsValue::Undefined));
    }
    out.reverse();
    out
}

/// Property access and object-to-primitive conversion can run
/// user code (getters, proxy traps, `valueOf`/`toString`) that
/// observes script-level slots directly via `globalThis` or the
/// global environment, so global frames materialise unit slots
/// before them. Function frames skip this: their slotted names
/// are unobservable during such conversions (captured names
/// stay environment-backed).
fn materialise_before_user_code(
    interp: &Interpreter,
    frame: &mut VmFrame,
    locals: &[crate::vm::bytecode::LocalSlot],
) {
    if interp.env_is_global_vm(&frame.var_env) {
        let var_env = frame.var_env.clone();
        interp.flush_local_slots_vm(&var_env, locals, &frame.slots, &mut frame.dirty);
    }
}

fn execute_inner(
    interp: &mut Interpreter,
    compiled: &Rc<CompiledFunction>,
    frame: &mut VmFrame,
    mode: FrameMode,
) -> Result<JsValue, FlowError> {
    let chunk = &compiled.chunk;
    loop {
        interp.check_exec_budget()?;
        if frame.ip >= chunk.ops.len() {
            return Ok(match mode {
                FrameMode::Script => frame.last_result.clone(),
                FrameMode::Function => JsValue::Undefined,
            });
        }
        let ip = frame.ip;
        compiled.record(ip);
        let op = &chunk.ops[ip];
        frame.ip += 1;
        match op {
            Op::Const(index) => {
                let value = chunk
                    .constants
                    .get(*index as usize)
                    .map(const_to_value)
                    .unwrap_or(JsValue::Undefined);
                frame.stack.push(value);
            }
            Op::LoadName(index) => {
                let name = const_name(&chunk.constants, *index);
                let value = interp.load_name_vm(name)?;
                frame.stack.push(value);
            }
            Op::LoadNameOrUndef(index) => {
                let name = const_name(&chunk.constants, *index);
                let value = interp.load_name_or_undefined_vm(name);
                frame.stack.push(value);
            }
            Op::StoreName(index) => {
                let value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                let name = const_name(&chunk.constants, *index);
                interp.assign_identifier_pub(name, value)?;
            }
            Op::DefineName(index, mutable) => {
                let value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                let name = const_name(&chunk.constants, *index);
                interp.define_name_vm(name, value, *mutable);
            }
            Op::DefineVar(index) => {
                let value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                let name = const_name(&chunk.constants, *index);
                interp.define_var_vm(name, value);
            }
            Op::LoadThis => {
                frame.stack.push(interp.this.clone());
            }
            Op::Pop => {
                frame.stack.pop();
            }
            Op::Dup => {
                let value = frame.stack.last().cloned().unwrap_or(JsValue::Undefined);
                frame.stack.push(value);
            }
            Op::Swap => {
                let top = frame.stack.pop().unwrap_or(JsValue::Undefined);
                let second = frame.stack.pop().unwrap_or(JsValue::Undefined);
                frame.stack.push(top);
                frame.stack.push(second);
            }
            Op::Binary(kind) => {
                let right = frame.stack.pop().unwrap_or(JsValue::Undefined);
                let left = frame.stack.pop().unwrap_or(JsValue::Undefined);
                if left.is_object() || right.is_object() {
                    // ToPrimitive may run user code observing globals.
                    materialise_before_user_code(interp, frame, &chunk.locals);
                }
                let value = interp.eval_binary_op_pub((*kind).into(), &left, &right)?;
                frame.stack.push(value);
            }
            Op::Negate => {
                let value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                if value.is_object() {
                    materialise_before_user_code(interp, frame, &chunk.locals);
                }
                let n = interp.to_number_value(&value)?;
                frame.stack.push(JsValue::Number(-n));
            }
            Op::Not => {
                let value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                frame.stack.push(JsValue::Bool(!value.to_boolean()));
            }
            Op::BitNot => {
                let value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                if value.is_object() {
                    materialise_before_user_code(interp, frame, &chunk.locals);
                }
                let n = interp.to_number_value(&value)?;
                frame
                    .stack
                    .push(JsValue::Number(f64::from(!crate::value::number::to_int32(
                        n,
                    ))));
            }
            Op::Typeof => {
                let value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                frame
                    .stack
                    .push(JsValue::String(value.type_of().to_string()));
            }
            Op::Void => {
                frame.stack.pop();
                frame.stack.push(JsValue::Undefined);
            }
            Op::ToString => {
                let value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                if value.is_object() {
                    materialise_before_user_code(interp, frame, &chunk.locals);
                }
                let s = interp.to_js_string(&value)?;
                frame.stack.push(JsValue::String(s));
            }
            Op::IsNullish => {
                let value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                frame.stack.push(JsValue::Bool(value.is_nullish()));
            }
            Op::LoadLocal(index) => {
                let value = frame
                    .slots
                    .get(*index as usize)
                    .cloned()
                    .unwrap_or(JsValue::Undefined);
                frame.stack.push(value);
            }
            Op::LoadLocalOrUndef(index) => {
                let value = frame
                    .slots
                    .get(*index as usize)
                    .cloned()
                    .unwrap_or(JsValue::Undefined);
                frame.stack.push(value);
            }
            Op::StoreLocal(index) => {
                let value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                let kind = chunk.locals.get(*index as usize).map(|local| local.kind);
                match kind {
                    Some(kind) if !kind.mutable() => {
                        return Err(type_error_pub(
                            "Assignment to constant variable.".to_string(),
                        ));
                    }
                    Some(_) => {
                        if let Some(slot) = frame.slots.get_mut(*index as usize) {
                            *slot = value;
                        }
                        if let Some(flag) = frame.dirty.get_mut(*index as usize) {
                            *flag = true;
                        }
                    }
                    None => {
                        return Err(type_error_pub(format!("local slot {index} out of range")));
                    }
                }
            }
            Op::DefineLocal(index) => {
                let value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                match frame.slots.get_mut(*index as usize) {
                    Some(slot) => {
                        *slot = value;
                    }
                    None => {
                        return Err(type_error_pub(format!("local slot {index} out of range")));
                    }
                }
                if let Some(flag) = frame.dirty.get_mut(*index as usize) {
                    *flag = true;
                }
            }
            Op::Jump(target) => {
                frame.ip = *target as usize;
            }
            Op::JumpIfFalse(target) => {
                let value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                if !value.to_boolean() {
                    frame.ip = *target as usize;
                }
            }
            Op::JumpIfTrue(target) => {
                let value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                if value.to_boolean() {
                    frame.ip = *target as usize;
                }
            }
            Op::JumpIfNotNullish(target) => {
                // Pops the tested copy (the compiler emits Dup
                // before it): not-nullish jumps with the
                // original value still on the stack.
                let value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                if !value.is_nullish() {
                    frame.ip = *target as usize;
                }
            }
            Op::Call(nargs) => {
                let args = pop_n(&mut frame.stack, *nargs as usize);
                let callee = frame.stack.pop().unwrap_or(JsValue::Undefined);
                // Plain calls pass `undefined` as `this`
                // (substituted per callee strictness by
                // resolve_this in the interpreter), matching
                // the tree-walker's eval_callee.
                let value = interp.call_value(callee, JsValue::Undefined, args)?;
                let var_env = frame.var_env.clone();
                interp.reload_local_slots_vm(
                    &var_env,
                    &chunk.locals,
                    &mut frame.slots,
                    &mut frame.dirty,
                );
                frame.stack.push(value);
            }
            Op::CallWithThis(nargs) => {
                let args = pop_n(&mut frame.stack, *nargs as usize);
                let callee = frame.stack.pop().unwrap_or(JsValue::Undefined);
                let this = frame.stack.pop().unwrap_or(JsValue::Undefined);
                let value = interp.call_value(callee, this, args)?;
                let var_env = frame.var_env.clone();
                interp.reload_local_slots_vm(
                    &var_env,
                    &chunk.locals,
                    &mut frame.slots,
                    &mut frame.dirty,
                );
                frame.stack.push(value);
            }
            Op::New(nargs) => {
                let args = pop_n(&mut frame.stack, *nargs as usize);
                let callee = frame.stack.pop().unwrap_or(JsValue::Undefined);
                let value = interp.construct_value(callee, args)?;
                let var_env = frame.var_env.clone();
                interp.reload_local_slots_vm(
                    &var_env,
                    &chunk.locals,
                    &mut frame.slots,
                    &mut frame.dirty,
                );
                frame.stack.push(value);
            }
            Op::GetProp(index) => {
                let obj = frame.stack.pop().unwrap_or(JsValue::Undefined);
                materialise_before_user_code(interp, frame, &chunk.locals);
                let key = const_name(&chunk.constants, *index);
                let value = get_prop_cached(interp, compiled, ip, &obj, key)?;
                frame.stack.push(value);
            }
            Op::GetComputed => {
                let key_value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                let obj = frame.stack.pop().unwrap_or(JsValue::Undefined);
                materialise_before_user_code(interp, frame, &chunk.locals);
                let key = interp.to_property_key(&key_value)?;
                let value = interp.get_property_key(&obj, &key)?;
                frame.stack.push(value);
            }
            Op::SetProp(index) => {
                let value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                let obj = frame.stack.pop().unwrap_or(JsValue::Undefined);
                materialise_before_user_code(interp, frame, &chunk.locals);
                let key = const_name(&chunk.constants, *index);
                interp.set_property(&obj, key, value.clone())?;
                frame.stack.push(value);
            }
            Op::SetComputed => {
                let value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                let key_value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                let obj = frame.stack.pop().unwrap_or(JsValue::Undefined);
                materialise_before_user_code(interp, frame, &chunk.locals);
                let key = interp.to_property_key(&key_value)?;
                interp.set_property_key(&obj, &key, value.clone())?;
                frame.stack.push(value);
            }
            Op::ArrayLit(n) => {
                let values = pop_n(&mut frame.stack, *n as usize);
                let value = interp.create_array(values);
                frame.stack.push(value);
            }
            Op::ObjectLit(first_key, n) => {
                let values = pop_n(&mut frame.stack, *n as usize);
                let object = interp.create_object("Object", Some(interp.object_prototype_value()));
                if let Some(obj) = object.as_object() {
                    for (offset, value) in values.into_iter().enumerate() {
                        let key = const_name(&chunk.constants, first_key + offset as u32);
                        obj.set(key, value);
                    }
                }
                frame.stack.push(object);
            }
            Op::Return => {
                let value = frame.stack.pop().unwrap_or(JsValue::Undefined);
                return Ok(value);
            }
            Op::EnterBlock => {
                frame.env_stack.push(interp.env.clone());
                interp.env = interp.env.child(false);
            }
            Op::ExitBlock => {
                if let Some(saved) = frame.env_stack.pop() {
                    interp.env = saved;
                }
            }
            Op::MakeFunction(index) => {
                let value = match chunk.templates.get(*index as usize) {
                    Some(template) => interp.make_closure_vm(template),
                    None => {
                        return Err(type_error_pub(
                            "bytecode template index out of range".to_string(),
                        ))
                    }
                };
                frame.stack.push(value);
            }
            Op::SetResult => {
                frame.last_result = frame.stack.pop().unwrap_or(JsValue::Undefined);
            }
            Op::Materialize => {
                // Materialisation point (M2-15): unit slots flush
                // to the var-scope environment so the upcoming
                // call/closure/deopt observes current values.
                // Snapshots are taken on demand via
                // VmFrame::materialize, not cloned per hit.
                frame.materializations += 1;
                let var_env = frame.var_env.clone();
                interp.flush_local_slots_vm(
                    &var_env,
                    &chunk.locals,
                    &frame.slots,
                    &mut frame.dirty,
                );
            }
        }
    }
}

fn get_prop_cached(
    interp: &mut Interpreter,
    compiled: &Rc<CompiledFunction>,
    ip: usize,
    obj: &JsValue,
    key: &str,
) -> Result<JsValue, FlowError> {
    let Some(js_obj) = obj.as_object() else {
        return interp.get_property(obj, key);
    };
    let holder_id = js_obj.identity_id();
    // Fast path: same holder + key, and the holder's current
    // own-data descriptor still carries the cached value.
    let cached_hit: Option<JsValue> = {
        let feedback = compiled.feedback.borrow();
        let site = feedback.get(ip);
        match site {
            Some(site)
                if site.last_holder == holder_id
                    && site.last_key == key
                    && site.last_value.is_some() =>
            {
                let cached = site.last_value.clone().expect("checked is_some");
                let current = js_obj.own_descriptor(key).and_then(|d| d.data_value());
                if current.as_ref() == Some(&cached) {
                    Some(cached)
                } else {
                    None
                }
            }
            _ => None,
        }
    };
    if let Some(cached) = cached_hit {
        if let Some(site) = compiled.feedback.borrow_mut().get_mut(ip) {
            site.ic_hits += 1;
        }
        return Ok(cached);
    }
    let value = interp.get_property(obj, key)?;
    if let Some(site) = compiled.feedback.borrow_mut().get_mut(ip) {
        site.ic_misses += 1;
        site.last_holder = holder_id;
        site.last_key = key.to_string();
        site.last_value = js_obj.own_descriptor(key).and_then(|d| d.data_value());
    }
    Ok(value)
}

/// Evaluate `source` with an explicit execution mode — the
/// differential-testing entry point. Each call builds a fresh
/// interpreter, so tree-walker and VM runs are independent.
pub fn eval_with_mode(source: &str, mode: ExecMode) -> VortexResult<JsValue> {
    let tokens = lexer::lex(source);
    let program = parser::parse(&tokens)?;
    let mut interp = Interpreter::new();
    interp.set_exec_mode(mode);
    interp.run(&program)
}

/// Run `source` on both engines in fresh interpreters and
/// return both results (tree-walker, VM). Used by differential
/// tests; a mismatch is a VM bug by definition.
pub fn eval_differential(source: &str) -> (VortexResult<JsValue>, VortexResult<JsValue>) {
    let tree = eval_with_mode(source, ExecMode::TreeOnly);
    let vm = eval_with_mode(source, ExecMode::Auto);
    (tree, vm)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn both_ok(src: &str) -> JsValue {
        let (tree, vm) = eval_differential(src);
        let tree = tree.expect("tree-walker run");
        let vm = vm.expect("vm run");
        assert_eq!(vm, tree, "differential mismatch for {src:?}");
        tree
    }

    #[test]
    fn differential_arithmetic_and_control_flow() {
        assert_eq!(both_ok("1 + 2 * 3"), JsValue::Number(7.0));
        assert_eq!(
            both_ok("var s = 0; for (var i = 0; i < 10; i++) { s += i; } s"),
            JsValue::Number(45.0)
        );
        assert_eq!(
            both_ok("var x = 5; while (x > 0) { x--; } x"),
            JsValue::Number(0.0)
        );
        assert_eq!(
            both_ok("function fib(n) { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); } fib(10)"),
            JsValue::Number(55.0)
        );
    }

    #[test]
    fn differential_objects_methods_and_closures() {
        assert_eq!(
            both_ok("var o = { x: 5, m: function() { return 1; }, get: null }; o.x"),
            JsValue::Number(5.0)
        );
        assert_eq!(
            both_ok(
                "function Counter() { this.n = 0; this.inc = function() { return 1; }; } \
                 var c = new Counter(); typeof c.inc"
            ),
            JsValue::String("function".to_string())
        );
        assert_eq!(
            both_ok(
                "var count = 0; function inc() { count = count + 1; return count; } \
                 inc(); inc(); count"
            ),
            JsValue::Number(2.0)
        );
    }

    #[test]
    fn differential_object_numeric_keys_use_js_formatting() {
        // Object-literal numeric keys go through JS
        // Number::toString in both engines (`1e+21`, `1e-7`),
        // never Rust's f64 Display (`1000...`, `0.0000001`).
        assert_eq!(
            both_ok(
                "var o = { 1e21: 'a', 1e-7: 'b' }; \
                 Object.keys(o).join('|') + ':' + o['1e+21'] + ':' + o['1e-7']"
            ),
            JsValue::String("1e+21|1e-7:a:b".to_string())
        );
        assert_eq!(
            both_ok("var o = { 1.5e21: 'a', 0.000001: 'b', 42: 'c' }; Object.keys(o).join('|')"),
            JsValue::String("42|1.5e+21|0.000001".to_string())
        );
    }

    #[test]
    fn differential_completion_and_return_semantics() {
        // Block functions fall off the end -> undefined (both engines).
        assert_eq!(
            both_ok("function f() { 42; } typeof f()"),
            JsValue::String("undefined".to_string())
        );
        assert_eq!(
            both_ok("function g() { return 7; } g()"),
            JsValue::Number(7.0)
        );
        assert_eq!(
            both_ok("var a = [1, 2, 3]; a.length = 1; a.join(',')"),
            JsValue::String("1".to_string())
        );
    }

    #[test]
    fn jump_if_not_nullish_pops_tested_copy() {
        // Hand-built `a ?? b`: dup, jump-if-not-nullish (pops
        // the copy), pop, evaluate right-hand side.
        fn run(left: Const) -> JsValue {
            use crate::vm::bytecode::Chunk;
            let chunk = Chunk {
                name: "nullish".to_string(),
                ops: vec![
                    Op::Const(0),
                    Op::Dup,
                    Op::JumpIfNotNullish(5),
                    Op::Pop,
                    Op::Const(1),
                    Op::Return,
                ],
                constants: vec![left, Const::Num(5.0), Const::Num(7.0)],
                locals: Vec::new(),
                templates: Vec::new(),
            };
            chunk.verify().expect("chunk verifies");
            let compiled = Rc::new(CompiledFunction::new(chunk));
            let mut interp = Interpreter::new();
            execute(&mut interp, &compiled, FrameMode::Function).expect("run")
        }
        assert_eq!(run(Const::Null), JsValue::Number(5.0));
        assert_eq!(run(Const::Undef), JsValue::Number(5.0));
        // Non-nullish constant 7 is index 2 in run()'s pool
        // construction below: rebuild explicitly for clarity.
        use crate::vm::bytecode::Chunk;
        let chunk = Chunk {
            name: "nullish7".to_string(),
            ops: vec![
                Op::Const(0),
                Op::Dup,
                Op::JumpIfNotNullish(5),
                Op::Pop,
                Op::Const(1),
                Op::Return,
            ],
            constants: vec![Const::Num(7.0), Const::Num(5.0)],
            locals: Vec::new(),
            templates: Vec::new(),
        };
        chunk.verify().expect("chunk verifies");
        let compiled = Rc::new(CompiledFunction::new(chunk));
        let mut interp = Interpreter::new();
        assert_eq!(
            execute(&mut interp, &compiled, FrameMode::Function).expect("run"),
            JsValue::Number(7.0)
        );
    }

    #[test]
    fn differential_literal_width_boundaries() {
        // Array/object literal counts are u16 operands: at the
        // limit compilation succeeds, past it the compiler must
        // reject as Unsupported (tree-walker fallback) instead
        // of truncating the count. Tested at compiler level
        // with fabricated AST — parsing 65k-element sources is
        // quadratic in the harness parser and not under test.
        use crate::ast::expr::{Expr as AstExpr, ExprKind, Property, PropertyKey, PropertyKind};
        use crate::ast::span::Span;
        use crate::ast::stmt::StmtKind;
        use crate::ast::{Program, Stmt};

        fn expr_stmt(kind: ExprKind) -> Program {
            Program {
                body: vec![Stmt {
                    kind: StmtKind::Expr(AstExpr {
                        kind,
                        span: Span::DUMMY,
                    }),
                    span: Span::DUMMY,
                }],
                is_module: false,
            }
        }
        fn number(n: f64) -> AstExpr {
            AstExpr {
                kind: ExprKind::Number(n),
                span: Span::DUMMY,
            }
        }

        let at_limit = expr_stmt(ExprKind::Array(
            (0..u16::MAX as usize).map(|_| Some(number(1.0))).collect(),
        ));
        let chunk =
            crate::vm::compiler::compile_script(&at_limit.body).expect("at-limit array compiles");
        chunk.verify().expect("at-limit chunk verifies");

        let over_limit = expr_stmt(ExprKind::Array(
            (0..=u16::MAX as usize).map(|_| Some(number(1.0))).collect(),
        ));
        assert!(
            crate::vm::compiler::compile_script(&over_limit.body).is_err(),
            "over-wide array literal must be Unsupported, not truncated"
        );

        let object = |count: usize| {
            expr_stmt(ExprKind::Object(
                (0..count)
                    .map(|i| Property {
                        key: PropertyKey::Ident(format!("k{i}")),
                        value: number(i as f64),
                        kind: PropertyKind::Init,
                    })
                    .collect(),
            ))
        };
        assert!(
            crate::vm::compiler::compile_script(&object(u16::MAX as usize).body).is_ok(),
            "at-limit object compiles"
        );
        assert!(
            crate::vm::compiler::compile_script(&object(u16::MAX as usize + 1).body).is_err(),
            "over-wide object literal must be Unsupported, not truncated"
        );
    }

    #[test]
    fn materialized_frame_captures_state() {
        let mut frame = VmFrame {
            ip: 3,
            stack: vec![JsValue::Number(1.0)],
            slots: vec![JsValue::Number(4.0)],
            dirty: vec![true],
            var_env: Environment::new(None),
            last_result: JsValue::Number(9.0),
            env_stack: Vec::new(),
            base_env: Environment::new(None),
            materializations: 0,
        };
        let snap = frame.materialize("fn", &frame.base_env.clone(), &JsValue::Null);
        assert_eq!(snap.ip, 3);
        assert_eq!(snap.stack, vec![JsValue::Number(1.0)]);
        assert_eq!(snap.slots, vec![JsValue::Number(4.0)]);
        assert_eq!(snap.dirty, vec![true]);
        assert_eq!(snap.last_result, JsValue::Number(9.0));
        frame.materializations += 1;
        assert_eq!(frame.materializations, 1);
    }

    #[test]
    fn differential_this_and_bitnot() {
        // Plain calls substitute undefined `this` (never the
        // caller's), whether the callee runs on the VM or not.
        assert_eq!(
            both_ok(
                "function outer() { function inner() { return this === globalThis; } \
                 return inner(); } outer.call({x: 1})"
            ),
            JsValue::Bool(true)
        );
        assert_eq!(
            both_ok("function f() { return this === globalThis; } f()"),
            JsValue::Bool(true)
        );
        // Bitwise NOT goes through ToInt32 (no string concat,
        // no truncation shortcuts).
        assert_eq!(both_ok("~5.5"), JsValue::Number(-6.0));
        assert_eq!(both_ok("~'5'"), JsValue::Number(-6.0));
        assert_eq!(both_ok("~undefined"), JsValue::Number(-1.0));
        assert_eq!(both_ok("~null"), JsValue::Number(-1.0));
    }

    #[test]
    fn differential_let_const_global_mirroring() {
        // let/const globals are declarative-only; var mirrors
        // onto globalThis. Both engines must agree.
        assert_eq!(both_ok("let x = 1; globalThis.x"), JsValue::Undefined);
        assert_eq!(both_ok("const y = 2; globalThis.y"), JsValue::Undefined);
        assert_eq!(both_ok("var z = 3; globalThis.z"), JsValue::Number(3.0));
    }

    fn both_same(src: &str) {
        let (tree, vm) = eval_differential(src);
        match (&tree, &vm) {
            (Ok(a), Ok(b)) => assert_eq!(a, b, "slot mismatch for {src:?}"),
            (Err(a), Err(b)) => assert_eq!(
                format!("{a:?}"),
                format!("{b:?}"),
                "slot error mismatch for {src:?}"
            ),
            _ => panic!("slot outcome mismatch for {src:?}: tree={tree:?} vm={vm:?}"),
        }
    }

    #[test]
    fn differential_local_slots() {
        // Shadowing: block slots are distinct from unit slots.
        assert_eq!(
            both_ok("var x = 1; { let x = 2; x; } x"),
            JsValue::Number(1.0)
        );
        assert_eq!(
            both_ok("var x = 1; var r = 0; { let x = 2; r = x; } r"),
            JsValue::Number(2.0)
        );
        assert_eq!(both_ok("var x = 1; { var x = 2; } x"), JsValue::Number(2.0));
        assert_eq!(both_ok("let x = 1; { let x = 2; } x"), JsValue::Number(1.0));
        assert_eq!(
            both_ok("function f(x) { { let x = 9; } return x; } f(3)"),
            JsValue::Number(3.0)
        );
        // Parameters, defaults, rest, and same-name vars init
        // from the interpreter-bound environment.
        assert_eq!(
            both_ok("function f(a = 5) { var b = a + 1; let c = b + 1; return c; } f()"),
            JsValue::Number(7.0)
        );
        assert_eq!(
            both_ok("function g(a, ...rest) { return rest.length + a; } g(10, 1, 2)"),
            JsValue::Number(12.0)
        );
        assert_eq!(
            both_ok("function f(x) { var x = 7; return x; } f(3)"),
            JsValue::Number(7.0)
        );
        // Updates and compound assignment through slots.
        assert_eq!(both_ok("let a = 1; a++; a"), JsValue::Number(2.0));
        assert_eq!(both_ok("let a = 1; ++a"), JsValue::Number(2.0));
        assert_eq!(both_ok("var a = 1; a += 5; a"), JsValue::Number(6.0));
        assert_eq!(
            both_ok("let q = 5; typeof q"),
            JsValue::String("number".to_string())
        );
        assert_eq!(
            both_ok("typeof nothere"),
            JsValue::String("undefined".to_string())
        );
        // Captured unit names stay environment-backed and keep
        // closure-by-reference semantics.
        assert_eq!(
            both_ok(
                "function outer() { let c = 0; function inc() { c = c + 1; return c; } \
                 inc(); inc(); return c; } outer()"
            ),
            JsValue::Number(2.0)
        );
        assert_eq!(
            both_ok("var x = 0; function set(v) { x = v; } set(41); x"),
            JsValue::Number(41.0)
        );
        // Const assignment through a slot errors identically.
        both_same("const c = 1; c = 2; c");
        both_same("const c = 1; c += 2; c");
        for src in [
            "function f() { return x; var x = 5; } f()",
            "function f(x) { x = 8; var x; return x; } f(3)",
            "var s = 0; for (var i = 0; i < 3; i++) { let q = i * 2; s += q; } s",
            "let x = 1; { let x = 2; x = 3; } x",
            "x; var x = 5; x",
            "var x = 1; globalThis.x = 9; x",
            "var z = 3; z = 4; globalThis.z",
            "var z = 3; z++; globalThis.z",
            "let x = 1; function getX() { return x; } var o = {}; \
             Object.defineProperty(o, 'p', { get: getX }); x = 2; o.p",
            "var x = 1; function getX() { return globalThis.x; } var o = {}; \
             Object.defineProperty(o, 'p', { get: getX }); x = 2; o.p",
            "var x = 1; function val() { return x; } var o = { valueOf: val }; x = 2; o + 0",
            "var x = 1; function val() { return globalThis['x']; } var o = { valueOf: val }; x = 2; o + 0",
            "var x = 1; function val() { var k = 'x'; return globalThis[k]; } var o = { valueOf: val }; x = 2; o + 0",
            "var z = 0; for (var i = 0; i < 3; i++) { z++; } globalThis.z",
            "var s = 0; for (var i = 0; i < 5; i++) { let q = i; \
             if (i === 2) { continue; } if (i === 4) { break; } s += q; } s",
            "if (false) { var u = 5; } typeof u",
            "var x = 9; if (false) { let x = 1; } x",
            "{ y = 5; var y = 6; } y",
            "var x = 5; var r = 0; { let x = x + 1; r = x; } r + x",
            "function f(x) { { var x = 9; } return x; } f(1)",
            "function f() { return 1; } f = 5; f",
            "function f(a) { return arguments.length + a; } f(3, 4)",
            "{ const c = 1; c = 2; }",
            "const c = 1; c++;",
            "var x = 7; var r = 0; { r = x; let x = 1; } r",
            "var s = 0; var i = 0; while (i < 3) { let q = i + 10; s += q; i++; } s",
            "function outer(x) { function get() { return x; } return get(); } outer(7)",
            "function get() { return y; } var y = 5; get()",
            "function get() { return y; } let y = 5; get()",
            "function f() { var a = 1; g = 5; return a + g; } f()",
            "function f(g) { function g() { return 9; } return g(); } f(123)",
            "var x = 3; var o = { x: x }; o.x",
            "var x = 1; eval('x = 5'); x",
            "function f(a, a) { return a; } f(1, 2)",
            "var a = 1; var b = 2; var t = a; a = b; b = t; a + b",
        ] {
            both_same(src);
        }
    }

    #[test]
    fn slotted_script_globals_persist_across_runs() {
        // Frame-exit flush must leave script `var` slots visible
        // (in the environment and on globalThis) to later runs
        // on the same interpreter, on both engines.
        fn run_sequence(mode: ExecMode) -> JsValue {
            let mut interp = Interpreter::new();
            interp.set_exec_mode(mode);
            for src in [
                "var x = 0; for (var i = 0; i < 5; i++) { x += i; } x",
                "x + globalThis.x",
            ] {
                let tokens = lexer::lex(src);
                let program = parser::parse(&tokens).expect("parse");
                let value = interp.run(&program).expect("run");
                if src.ends_with("globalThis.x") {
                    return value;
                }
            }
            JsValue::Undefined
        }
        assert_eq!(run_sequence(ExecMode::Auto), JsValue::Number(20.0));
        assert_eq!(run_sequence(ExecMode::TreeOnly), JsValue::Number(20.0));
    }

    #[test]
    fn callee_mutation_of_global_is_reloaded_after_call() {
        // `setter` is defined by an earlier run, so `x` is not
        // captured by any template in the second unit and is
        // slotted there; flush-before-call plus reload-after-call
        // must surface the callee's environment mutation.
        fn run_sequence(mode: ExecMode) -> JsValue {
            let mut interp = Interpreter::new();
            interp.set_exec_mode(mode);
            let mut last = JsValue::Undefined;
            for src in [
                "var x = 0; function setter(v) { x = v; }",
                "var x = 0; setter(41); x = x + 1; x",
            ] {
                let tokens = lexer::lex(src);
                let program = parser::parse(&tokens).expect("parse");
                last = interp.run(&program).expect("run");
            }
            last
        }
        assert_eq!(run_sequence(ExecMode::Auto), JsValue::Number(42.0));
        assert_eq!(run_sequence(ExecMode::TreeOnly), JsValue::Number(42.0));
    }

    #[test]
    fn differential_script_completion_values() {
        for src in [
            "if (true) { 5; }",
            "if (true) 5;",
            "if (false) 5;",
            "if (false) { 5; } else { 6; }",
            "var i = 0; while (i < 1) { i++; 5; }",
            "while (false) { 5; }",
            "for (var i = 0; i < 3; i++) {}",
            "for (var i = 0; i < 3; i++) { 9; }",
            "1; function f() {}",
            "{ 5; }",
            "1; { 5; }",
            "1; var x = 2;",
            "1; var x;",
            "1; if (true) {}",
            "1; {}",
            "1; ;",
            "do { 7; } while (false)",
            "1; do { 7; } while (false)",
            "var i = 0; while (i < 3) { i++; break; }",
            "1; var i = 0; while (i < 3) { i++; 8; break; }",
            "if (true) {} else { 3; }",
            "var s = 0; for (var i = 0; i < 3; i++) { s += i; if (i === 2) { continue; } }",
            "var i = 0; while (i < 3) { i++; i; if (i === 3) continue; }",
            "var i = 0; do { i++; i; if (i === 3) continue; } while (i < 3);",
            "var i = 0; while (i < 3) { i++; if (i === 2) continue; i; }",
        ] {
            let (tree, vm) = eval_differential(src);
            match (&tree, &vm) {
                (Ok(a), Ok(b)) => assert_eq!(a, b, "completion mismatch for {src:?}"),
                (Err(a), Err(b)) => assert_eq!(
                    format!("{a:?}"),
                    format!("{b:?}"),
                    "completion error mismatch for {src:?}"
                ),
                _ => panic!("completion outcome mismatch for {src:?}: tree={tree:?} vm={vm:?}"),
            }
        }
    }

    #[test]
    fn differential_break_continue_in_blocks() {
        // Regression: compiler block-depth accounting panicked
        // (subtract overflow) on continue/break inside a block.
        assert_eq!(
            both_ok("for (var i = 0; i < 3; i++) { continue; } i"),
            JsValue::Number(3.0)
        );
        assert_eq!(
            both_ok("var i = 0; while (true) { i++; if (i > 2) { break; } } i"),
            JsValue::Number(3.0)
        );
        assert_eq!(
            both_ok(
                "var s = 0; for (var i = 0; i < 5; i++) { if (i === 2) { continue; } s += i; } s"
            ),
            JsValue::Number(8.0)
        );
    }

    #[test]
    #[ignore = "profile corpus measurement; run with -- --nocapture --ignored"]
    fn profile_corpus() {
        let corpus: Vec<(&str, &str)> = vec![
            (
                "fib(18)",
                "function fib(n) { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); } fib(18)",
            ),
            (
                "loop-sum-200k",
                "var s = 0; for (var i = 0; i < 200000; i++) { s += i; } s",
            ),
            (
                "string-build-20k",
                "var s = ''; for (var i = 0; i < 20000; i++) { s += 'x'; } s.length",
            ),
            (
                "object-churn-20k",
                "var o = {a: 1, b: 2}; var s = 0; for (var i = 0; i < 20000; i++) { s += o.a + o.b; } s",
            ),
        ];
        for (label, src) in corpus {
            for (mode_name, mode) in [("tree", ExecMode::TreeOnly), ("vm", ExecMode::Auto)] {
                let mut times = Vec::new();
                for _ in 0..15 {
                    let start = std::time::Instant::now();
                    let _ = eval_with_mode(src, mode).expect("profile run");
                    times.push(start.elapsed());
                }
                times.sort();
                let p50 = times[times.len() / 2];
                let p95 = times[(times.len() as f64 * 0.95) as usize];
                eprintln!("PROFILE {label} {mode_name} p50={p50:?} p95={p95:?}");
            }
        }
    }
}
