//! Integration tests for the `spiral-vortex` public surface.
//!
//! **Wiring note (packet 1.6.2, 2026-06-16):** these tests exercise the
//! real end-to-end pipeline — `vortex_eval(script)` goes through
//! lex → parse → AST → tree-walking interpreter → `JsValue`. This is
//! the canonical "Vortex first functional slice" surface.
//!
//! The error/result types from packet 1.6.1 are also re-checked here so
//! the audit doesn't flag them as orphan.

use spiral_core::Result;
use spiral_vortex::{vortex_eval, JsValue, Vortex, VortexError, VortexResult};

// ---------------------------------------------------------------------------
// End-to-end functional slice (packet 1.6.2)
// ---------------------------------------------------------------------------

#[test]
fn vortex_eval_returns_undefined_for_empty_script() {
    let v = vortex_eval("").expect("empty script parses to empty program");
    assert_eq!(v, JsValue::Undefined);
}

#[test]
fn vortex_eval_returns_undefined_for_just_whitespace() {
    let v = vortex_eval("   \n\t  ").expect("whitespace parses cleanly");
    assert_eq!(v, JsValue::Undefined);
}

#[test]
fn vortex_eval_arithmetic_expression() {
    let v = vortex_eval("1 + 2 * 3").expect("arithmetic parses and evaluates");
    assert_eq!(v, JsValue::Number(7.0));
}

#[test]
fn vortex_eval_string_concatenation() {
    let v = vortex_eval("'hello' + ', ' + 'world'").expect("string concat parses and evaluates");
    assert_eq!(v, JsValue::String("hello, world".to_string()));
}

#[test]
fn vortex_eval_var_declaration_then_expression() {
    // `var x = 6; x * 7;` — the last expression statement is the
    // script's value (matches V8 / SpiderMonkey behaviour).
    let v = vortex_eval("var x = 6; x * 7").expect("var + expression evaluates");
    assert_eq!(v, JsValue::Number(42.0));
}

#[test]
fn vortex_eval_boolean_comparison() {
    let v = vortex_eval("1 < 2 === true").expect("comparison evaluates");
    assert_eq!(v, JsValue::Bool(true));
}

#[test]
fn vortex_eval_if_statement_returns_last_value() {
    let src = "if (1 < 2) { 100 } else { 200 }";
    let v = vortex_eval(src).expect("if statement evaluates");
    assert_eq!(v, JsValue::Number(100.0));
}

#[test]
fn vortex_eval_while_loop_zero_iterations() {
    let src = "var i = 0; while (false) { i = i + 1; } i";
    let v = vortex_eval(src).expect("zero-iter while loop");
    assert_eq!(v, JsValue::Number(0.0));
}

#[test]
fn vortex_eval_rejects_unterminated_string() {
    // The Vortex Phase 1 lexer is infallible — it emits a sentinel
    // `UnterminatedString` token. The parser rejects it, so the
    // public surface reports a `Parse` error.
    let result = vortex_eval("var s = 'oops");
    assert!(matches!(result, Err(VortexError::Parse { .. })));
}

#[test]
fn vortex_eval_parse_error_on_bogus_keyword() {
    let result = vortex_eval("var = 5");
    assert!(matches!(result, Err(VortexError::Parse { .. })));
}

// ---------------------------------------------------------------------------
// Wiring: error / result types are not orphan (packet 1.6.1 follow-up)
// ---------------------------------------------------------------------------

#[test]
fn vortex_error_type_is_publicly_named() {
    // Compile-time check: the error type is reachable by
    // name from outside the lib, and it converts into
    // `spiral_core::Result` for the wider error stack.
    let e: VortexError = VortexError::AllocFailure;
    let result: VortexResult<()> = Err(e);
    let _converted: Result<()> = result.map_err(|e| match e {
        VortexError::AllocFailure => spiral_core::Error::JavaScript("oom".to_string()),
        _ => spiral_core::Error::JavaScript("vortex".to_string()),
    });
}

#[test]
fn vortex_error_lex_carries_position() {
    let e = VortexError::Lex {
        message: "bad".into(),
        line: 3,
        col: 7,
    };
    match e {
        VortexError::Lex { line, col, .. } => {
            assert_eq!(line, 3);
            assert_eq!(col, 7);
        }
        _ => panic!("expected Lex variant"),
    }
}

// ---------------------------------------------------------------------------
// M2-05 language completion surface
// ---------------------------------------------------------------------------

fn eval_bool(src: &str) -> bool {
    match vortex_eval(src) {
        Ok(JsValue::Bool(b)) => b,
        other => panic!("expected Bool result from {src:?}, got {other:?}"),
    }
}

fn eval_number(src: &str) -> f64 {
    match vortex_eval(src) {
        Ok(JsValue::Number(n)) => n,
        other => panic!("expected Number result from {src:?}, got {other:?}"),
    }
}

/// Run scripts in order on one runtime and return the last
/// script's value. Microtasks drain at the end of each script,
/// so promise/async effects from earlier scripts are visible.
fn vortex_after(scripts: &[&str]) -> JsValue {
    let mut vortex = Vortex::new();
    vortex.init().expect("init");
    let mut last = JsValue::Undefined;
    for script in scripts {
        last = vortex.execute(script).expect("script executes");
    }
    last
}

#[test]
fn global_this_registration() {
    assert!(eval_bool(
        "globalThis === globalThis && globalThis.Promise === Promise && \
         globalThis.Object === Object && typeof globalThis === 'object'"
    ));
    assert!(eval_bool("var marker = 5; globalThis.marker === 5"));
    assert_eq!(eval_number("globalThis.extra = 9; extra"), 9.0);
}

#[test]
fn closures_capture_by_reference() {
    assert_eq!(
        eval_number(
            "var count = 0; function inc() { count = count + 1; return count; } \
             inc(); inc(); count"
        ),
        2.0
    );
    // Two closures over one binding observe each other's writes.
    assert_eq!(
        eval_number(
            "var pair = (function () { var n = 10; return [function () { n = n + 1; }, function () { return n; }]; })(); \
             pair[0](); pair[0](); pair[1]()"
        ),
        12.0
    );
    // `let` loop variables are per-iteration bindings.
    assert!(eval_bool(
        "var fns = []; for (let i = 0; i < 3; i++) { fns.push(function () { return i; }); } \
         fns[0]() === 0 && fns[1]() === 1 && fns[2]() === 2"
    ));
    // `var` loop variables are one shared binding.
    assert!(eval_bool(
        "var fns = []; for (var j = 0; j < 3; j++) { fns.push(function () { return j; }); } \
         fns[0]() === 3 && fns[2]() === 3"
    ));
}

#[test]
fn functions_recursion_defaults_rest_and_arguments() {
    assert_eq!(
        eval_number("var r = fact(5); function fact(n) { return n <= 1 ? 1 : n * fact(n - 1); } r"),
        120.0
    );
    assert_eq!(
        eval_number(
            "function f(a, b) { if (b === undefined) { b = 10; } return a + b; } f(1) + f(1, 2)"
        ),
        14.0
    );
    assert_eq!(
        eval_number(
            "function g() { var s = 0; for (var i = 0; i < arguments.length; i++) { s += arguments[i]; } return s; } g(1, 2, 3)"
        ),
        6.0
    );
    assert_eq!(
        eval_number("function h(first, ...rest) { return first + rest.length; } h(10, 1, 2, 3)"),
        13.0
    );
}

#[test]
fn method_this_call_apply_bind_and_arrow_this() {
    assert_eq!(
        eval_number(
            "var counter = { n: 0, inc: function () { this.n = this.n + 1; return this.n; } }; \
             counter.inc(); var f = counter.inc; f.call(counter); f.apply(counter); counter.n"
        ),
        3.0
    );
    assert_eq!(
        eval_number(
            "var obj = { n: 5, make: function () { var self = this; return function () { return self.n; }; } }; \
             var get = obj.make(); get()"
        ),
        5.0
    );
    assert!(eval_bool(
        "var obj = { n: 7, make: function () { return () => this.n; } }; \
         var get = obj.make(); get() === 7"
    ));
    assert_eq!(
        eval_number(
            "function add(a, b) { return a + b + this.base; } \
             var bound = add.bind({ base: 100 }, 1); bound(2)"
        ),
        103.0
    );
}

#[test]
fn classes_constructors_methods_statics_and_fields() {
    assert!(eval_bool(
        "class Point { constructor(x, y) { this.x = x; this.y = y; } \
         sum() { return this.x + this.y; } \
         static origin() { return new Point(0, 0); } \
         get isOrigin() { return this.x === 0 && this.y === 0; } } \
         var p = new Point(3, 4); \
         p.sum() === 7 && Point.origin().isOrigin && (p instanceof Point)"
    ));
    assert_eq!(
        eval_number(
            "class Rect { width = 2; height = 3; area() { return this.width * this.height; } } \
             new Rect().area()"
        ),
        6.0
    );
    assert!(eval_bool(
        "class Vec { constructor(v) { this.v = v; } double() { return this.v * 2; } } \
         var Cls = class { get() { return 42; } }; \
         new Vec(21).double() === 42 && new Cls().get() === 42"
    ));
}

#[test]
fn class_inheritance_and_super() {
    assert!(eval_bool(
        "class Animal { constructor(name) { this.name = name; } speak() { return this.name + ' makes a sound'; } } \
         class Dog extends Animal { constructor(name) { super(name); this.good = true; } speak() { return super.speak() + ' (woof)'; } } \
         var d = new Dog('Rex'); \
         d.speak() === 'Rex makes a sound (woof)' && d.good === true && (d instanceof Animal)"
    ));
    // Default derived constructor forwards arguments to super.
    assert_eq!(
        eval_number(
            "class Base { constructor(v) { this.v = v; } } \
             class Derived extends Base {} \
             new Derived(9).v"
        ),
        9.0
    );
}

#[test]
fn try_catch_throw_and_finally_values() {
    assert!(eval_bool(
        "var seen = ''; \
         try { throw { code: 7 }; } catch (e) { seen = e.code; } finally { seen = seen + '!'; } \
         seen === '7!'"
    ));
    assert!(eval_bool(
        "var msg = ''; try { null.x; } catch (e) { msg = e instanceof TypeError; } msg === true"
    ));
    assert!(matches!(
        vortex_eval("throw new RangeError('boom')"),
        Err(VortexError::RangeError(_))
    ));
}

#[test]
fn destructuring_and_control_statements() {
    assert_eq!(
        eval_number("const obj = { a: 3, b: 4 }; const { a, b: renamed = 10 } = obj; a + renamed"),
        7.0
    );
    assert_eq!(
        eval_number("const [first, , third = 30, ...rest] = [1, 2]; first + third + rest.length"),
        31.0
    );
    assert_eq!(
        eval_number(
            "var total = 0; outer: for (var i = 0; i < 3; i++) { for (var j = 0; j < 3; j++) { if (j === 1) { continue outer; } total = total + 1; } } total"
        ),
        3.0
    );
    assert_eq!(
        eval_number("var i = 0; do { i = i + 1; } while (i < 3); i"),
        3.0
    );
    assert_eq!(
        eval_number(
            "var r = ''; switch (2) { case 1: r = r + 'a'; case 2: r = r + 'b'; case 3: r = r + 'c'; break; default: r = r + 'd'; } r === 'bc' ? 1 : 0"
        ),
        1.0
    );
}

#[test]
fn operators_in_instanceof_and_typeof() {
    assert!(eval_bool(
        "var o = { x: 1 }; ('x' in o) && !(o instanceof Array) && (o instanceof Object) && (typeof missingName === 'undefined')"
    ));
    assert_eq!(eval_number("var a = [1, 2, 3]; a[1] + a.length"), 5.0);
    assert!(eval_bool(
        "1 + '2' === '12' && '5' - 2 === 3 && 5 % 2 === 1"
    ));
}

#[test]
fn promise_then_catch_finally_via_runtime() {
    let result = vortex_after(&[
        "var seen = ''; \
         Promise.resolve(20).then(function (v) { seen = seen + (v + 1); return 5; }) \
           .then(function (v) { seen = seen + ':' + v; }) \
           .catch(function () { seen = seen + ':err'; }) \
           .finally(function () { seen = seen + ':fin'; });",
        "seen",
    ]);
    assert_eq!(result, JsValue::String("21:5:fin".to_string()));
    let rejected = vortex_after(&[
        "var why = ''; Promise.reject('nope').then(function () { why = 'bad'; }).catch(function (e) { why = e; });",
        "why",
    ]);
    assert_eq!(rejected, JsValue::String("nope".to_string()));
}

#[test]
fn promise_combinators_via_runtime() {
    let all = vortex_after(&[
        "var total = 0; Promise.all([Promise.resolve(1), Promise.resolve(2), 3]).then(function (vs) { total = vs[0] + vs[1] + vs[2]; });",
        "total",
    ]);
    assert_eq!(all, JsValue::Number(6.0));
    let settled = vortex_after(&[
        "var summary = ''; \
         Promise.allSettled([Promise.resolve(1), Promise.reject('x')]).then(function (rs) { \
           summary = rs[0].status + ':' + rs[1].status + ':' + rs[1].reason; });",
        "summary",
    ]);
    assert_eq!(settled, JsValue::String("fulfilled:rejected:x".to_string()));
    let any = vortex_after(&[
        "var winner = ''; Promise.any([Promise.reject('a'), Promise.resolve('b')]).then(function (v) { winner = v; });",
        "winner",
    ]);
    assert_eq!(any, JsValue::String("b".to_string()));
    let race = vortex_after(&[
        "var first = ''; Promise.race([Promise.resolve('fast')]).then(function (v) { first = v; });",
        "first",
    ]);
    assert_eq!(race, JsValue::String("fast".to_string()));
}

#[test]
fn promise_executor_throw_thenable_and_identity() {
    let thrown = vortex_after(&[
        "var caught = ''; new Promise(function () { throw new TypeError('bad executor'); }) \
           .catch(function (e) { caught = (e instanceof TypeError) ? e.message : 'wrong'; });",
        "caught",
    ]);
    assert_eq!(thrown, JsValue::String("bad executor".to_string()));
    let thenable = vortex_after(&[
        "var got = 0; Promise.resolve({ then: function (res) { res(42); } }).then(function (v) { got = v; });",
        "got",
    ]);
    assert_eq!(thenable, JsValue::Number(42.0));
    assert!(eval_bool(
        "var p = Promise.resolve(1); Promise.resolve(p) === p"
    ));
}

#[test]
fn async_await_completion_and_rejection() {
    let doubled = vortex_after(&[
        "var out = 0; async function compute() { var v = await Promise.resolve(21); return v * 2; } \
         compute().then(function (v) { out = v; });",
        "out",
    ]);
    assert_eq!(doubled, JsValue::Number(42.0));

    let guarded = vortex_after(&[
        "var out = ''; \
         async function risky() { try { await Promise.reject(new RangeError('nope')); return 'bad'; } catch (e) { return e instanceof RangeError ? 'caught' : 'wrong'; } } \
         risky().then(function (v) { out = v; });",
        "out",
    ]);
    assert_eq!(guarded, JsValue::String("caught".to_string()));

    // An async function that throws before any await rejects its
    // promise instead of throwing to the caller.
    let flagged = vortex_after(&[
        "var flag = ''; async function boom() { throw new TypeError('bang'); } \
         boom().catch(function (e) { flag = e.message; });",
        "flag",
    ]);
    assert_eq!(flagged, JsValue::String("bang".to_string()));

    // Awaited plain values still suspend: synchronous code after
    // the call runs before the continuation.
    let ordered = vortex_after(&[
        "var order = ''; async function f() { order = order + 'a'; await 1; order = order + 'c'; } f(); order = order + 'b';",
        "order",
    ]);
    assert_eq!(ordered, JsValue::String("abc".to_string()));
}

#[test]
fn proxy_traps_and_forwarding() {
    const SETUP: &str = "var target = { a: 1 }; \
         var p = new Proxy(target, { \
           get: function (t, k) { return k === 'a' ? t[k] * 10 : t[k]; }, \
           set: function (t, k, v) { t[k] = v * 2; return true; }, \
           has: function (t, k) { return k === 'a'; }, \
           deleteProperty: function (t, k) { delete t[k]; return true; }, \
           ownKeys: function () { return ['a', 'extra']; } \
         }); ";
    assert!(eval_bool(&format!("{SETUP} p.a === 10")), "get trap");
    assert!(
        eval_bool(&format!("{SETUP} p.b = 21; target.b === 42")),
        "set trap"
    );
    assert!(
        eval_bool(&format!("{SETUP} ('a' in p)")),
        "has trap (present)"
    );
    assert!(
        eval_bool(&format!("{SETUP} !('b' in p)")),
        "has trap (absent)"
    );
    assert!(
        eval_bool(&format!("{SETUP} Reflect.ownKeys(p).length === 2")),
        "ownKeys trap"
    );
    assert!(
        eval_bool(&format!("{SETUP} delete p.a; !('a' in target)")),
        "deleteProperty trap"
    );
    // No traps: operations forward to the target, observing
    // later mutations of the target.
    assert_eq!(
        eval_number("var t = { x: 1 }; var p = new Proxy(t, {}); t.x = 41; p.x + 1"),
        42.0
    );
    // Callable Proxy apply trap.
    assert_eq!(
        eval_number(
            "var f = new Proxy(function (a, b) { return a + b; }, { \
               apply: function (target, thisArg, args) { return target(args[0], args[1]) * 10; } \
             }); f(2, 3)"
        ),
        50.0
    );
}

#[test]
fn reflect_operations() {
    assert!(eval_bool(
        "var o = { a: 1 }; \
         Reflect.set(o, 'b', 2) && Reflect.get(o, 'b') === 2 && Reflect.has(o, 'a') && \
         !Reflect.has(o, 'zzz') && \
         (function () { Reflect.defineProperty(o, 'c', { value: 3, enumerable: true }); return o.c === 3; })() && \
         Reflect.getOwnPropertyDescriptor(o, 'c').value === 3 && \
         Reflect.deleteProperty(o, 'a') && !Reflect.has(o, 'a') && \
         Reflect.getPrototypeOf(o) === Object.prototype"
    ));
    assert_eq!(
        eval_number("Reflect.apply(function (a, b) { return a * b; }, null, [6, 7])"),
        42.0
    );
    assert!(eval_bool(
        "function Box(v) { this.v = v; } \
         var made = Reflect.construct(Box, [11]); made instanceof Box && made.v === 11"
    ));
    assert!(eval_bool(
        "var base = {}; var child = {}; Reflect.setPrototypeOf(child, base); \
         Reflect.getPrototypeOf(child) === base"
    ));
}

#[test]
fn object_and_array_statics_and_methods() {
    assert!(eval_bool(
        "var o = Object.create({ inh: 1 }); o.own = 2; \
         Object.keys(o).length === 1 && Object.getPrototypeOf(o).inh === 1 && \
         Object.values(o)[0] === 2 && Object.entries(o)[0][0] === 'own'"
    ));
    assert!(eval_bool(
        "var o = {}; Object.defineProperty(o, 'fixed', { value: 5, enumerable: false }); \
         Object.keys(o).length === 0 && o.fixed === 5 && Object.freeze(o) === o && Object.isFrozen(o)"
    ));
    assert_eq!(
        eval_number(
            "var a = [3, 1, 2]; a.push(4); a.sort(function (x, y) { return x - y; }); \
             a.map(function (v) { return v * 2; }).join(',') === '2,4,6,8' ? a.length : 0"
        ),
        4.0
    );
    assert!(eval_bool(
        "Array.isArray([1]) && Array.of(1, 2).length === 2 && \
         [5, 6].indexOf(6) === 1 && [5, 6].includes(5) && \
         [1, [2, [3]]].flat(2).length === 3 && [1,2,3].reduce(function (s, v) { return s + v; }, 0) === 6"
    ));
    assert_eq!(
        eval_number("JSON.stringify({ a: [1, true, null] }).length"),
        19.0
    );
    assert!(eval_bool("JSON.parse('{\"x\": 42}').x === 42"));
    assert_eq!(eval_number("Math.max(1, 9, 3) + Math.floor(2.7)"), 11.0);
}

#[test]
fn error_constructors_and_catch_constructor_identity() {
    assert!(eval_bool(
        "var e = new TypeError('bad'); \
         (e instanceof TypeError) && (e instanceof Error) && e.constructor === TypeError && e.message === 'bad'"
    ));
    assert!(eval_bool(
        "var ok = false; \
         try { var n = null; n.x; } catch (caught) { ok = caught.constructor === TypeError; } ok"
    ));
}

#[test]
fn structured_clone_surface() {
    assert!(eval_bool(
        "var original = { nested: { n: 1 }, list: [1, { two: 2 }] }; \
         var clone = structuredClone(original); \
         clone.nested.n = 99; \
         original.nested.n === 1 && clone.list[1].two === 2 && clone !== original"
    ));
    assert!(eval_bool(
        "function Box(v) { this.v = v; } Box.prototype.get = function () { return this.v; }; \
         var clone = structuredClone(new Box(5)); \
         (clone instanceof Box) && clone.get() === 5"
    ));
    assert!(matches!(
        vortex_eval("structuredClone({ f: function () {} })"),
        Err(VortexError::TypeError(_))
    ));
}

#[test]
fn test262_harness_stub_runs() {
    // The authored Test262 stub prelude (assert/$DONE/compareArray)
    // must parse and run against the completed function/class/
    // member machinery.
    let stub = include_str!("../../../tests/test262-smoke/fixtures/harness/stub.js");
    let script = format!(
        "{stub}\n\
         assert(true); \
         assert.sameValue(1, 1); \
         assert.notSameValue(1, 2); \
         assert.compareArray([1, 2], [1, 2]); \
         assert.throws(TypeError, function () {{ var n = null; n.x; }}); \
         assert.throws(Test262Error, function () {{ throw new Test262Error('x'); }}); \
         true"
    );
    assert!(eval_bool(&script));
}

#[test]
fn block_function_without_return_yields_undefined() {
    // Review round 1 regression: a block body falling off the
    // end must return undefined, not its last statement's
    // completion value.
    assert!(eval_bool("function f() { 42; } typeof f() === 'undefined'"));
    assert!(eval_bool("function h() { 5 + 5; } h() === undefined"));
    assert!(eval_bool("function g() { ({a: 1}); } g() === undefined"));
    // Explicit returns and arrow expression bodies unaffected.
    assert_eq!(eval_number("function r() { return 7; } r()"), 7.0);
    assert_eq!(eval_number("var a = () => 3; a()"), 3.0);
}

#[test]
fn constructors_ignore_implicit_completion_objects() {
    // A constructor whose last statement evaluates to an object
    // must still yield `this`, never that object.
    assert!(eval_bool(
        "function Stack() { this.items = []; } \
         var s = new Stack(); s instanceof Stack && Array.isArray(s.items)"
    ));
    assert!(eval_bool(
        "function Counter() { this.n = 0; this.inc = function () { return 1; }; } \
         var c = new Counter(); typeof c.inc === 'function' && c.inc() === 1"
    ));
    assert!(eval_bool(
        "class C { constructor() { this.items = []; } } \
         var inst = new C(); inst instanceof C && Array.isArray(inst.items)"
    ));
    // An explicitly returned object still replaces `this`.
    assert!(eval_bool(
        "function W() { this.x = 1; return {y: 2}; } \
         new W().y === 2"
    ));
}

#[test]
fn frozen_array_length_is_not_writable() {
    let src = "var a = [1, 2]; Object.freeze(a); a.length = 5; a.length";
    assert_eq!(eval_number(src), 2.0);
    let src = "var b = [1]; Object.freeze(b); b.push(9); b.length";
    assert_eq!(eval_number(src), 1.0);
}

#[test]
fn switch_stops_evaluating_case_tests_at_match() {
    // Case tests after the matching case must not run.
    let src = "var log = ''; \
               function t(tag, v) { log += tag; return v; } \
               switch (2) { \
                 case t('one', 1): log += 'ONE'; break; \
                 case t('two', 2): log += 'TWO'; break; \
                 case t('three', 3): log += 'THREE'; break; \
               } \
               log";
    assert_eq!(
        crate::vortex_eval(src).expect("switch script"),
        spiral_vortex::JsValue::String("onetwoTWO".to_string())
    );
}

#[test]
fn static_class_inheritance_via_constructor_prototype() {
    // Review round 2 regression: a derived class constructor's
    // [[Prototype]] is the superclass constructor, so statics
    // (methods, getters, fields) inherit and `super` in static
    // methods resolves there.
    assert!(eval_bool(
        "class A { static m() { return 1; } } \
         class B extends A {} B.m() === 1"
    ));
    assert!(eval_bool(
        "class A { static m() { return 1; } } \
         class B extends A {} Object.getPrototypeOf(B) === A"
    ));
    assert!(eval_bool(
        "class A { static m() { return 'A'; } } \
         class B extends A { static m() { return super.m() + 'B'; } } \
         B.m() === 'AB'"
    ));
    assert!(eval_bool(
        "class A { static s = 5; static get p() { return 3; } } \
         class B extends A {} B.s === 5 && B.p === 3"
    ));
    // Instance inheritance and plain-class Function.prototype
    // linkage are unaffected.
    assert!(eval_bool(
        "class A { m() { return 1; } } class B extends A {} \
         new B().m() === 1 && typeof B.call === 'function'"
    ));
}

#[test]
fn invalid_array_length_writes_throw_range_error() {
    // Review round 2 regression: non-uint32 length values throw
    // RangeError instead of clearing the array / NaN length.
    for bad in ["'x'", "1.5", "NaN", "undefined", "-1", "4294967296"] {
        let src = format!(
            "var a = [1, 2, 3]; try {{ a.length = {bad}; 'no-throw'; }} \
             catch (e) {{ e.constructor.name }}"
        );
        assert_eq!(
            crate::vortex_eval(&src).expect("length script"),
            spiral_vortex::JsValue::String("RangeError".to_string()),
            "length = {bad}"
        );
    }
    assert!(eval_bool(
        "var a = [1, 2, 3]; try { a.length = 'x'; } catch (e) {} \
         a.length === 3 && a.join(',') === '1,2,3'"
    ));
    // Valid uint32 coercions still work.
    assert_eq!(
        eval_number("var a = [1, 2, 3]; a.length = null; a.length"),
        0.0
    );
    assert!(eval_bool(
        "var a = [1]; a.length = 4294967295; a.length === 4294967295"
    ));
}

#[test]
fn number_tostring_radix_digits() {
    // Review round 2 regression: digits >= 10 must render as
    // letters, not digit characters.
    assert!(eval_bool("(255).toString(16) === 'ff'"));
    assert!(eval_bool("(10).toString(16) === 'a'"));
    assert!(eval_bool("(26).toString(36) === 'q'"));
    assert!(eval_bool("(35).toString(36) === 'z'"));
    assert!(eval_bool("(-255).toString(16) === '-ff'"));
    assert!(eval_bool("(0).toString(16) === '0'"));
    assert!(eval_bool("(42).toString(10) === '42'"));
}
