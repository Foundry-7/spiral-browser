//! `Symbol` constructor, `Symbol.prototype`, the well-known
//! symbols, and the `Symbol.for`/`Symbol.keyFor` registry
//! (ECMA-262 §20.4).
//!
//! `Symbol()` returns a fresh primitive each call; `new Symbol()`
//! is a TypeError. Well-known symbols are minted once at install
//! and stored on both the constructor (`Symbol.iterator`, …)
//! and the interpreter's well-known table, which is how engine
//! internals (`@@toPrimitive`, `@@isConcatSpreadable`,
//! `@@species`, `@@toStringTag`, …) look them up by name.

use crate::error::VortexError;
use crate::value::jsvalue::SymbolData;
use crate::value::object::{JsObject, PropDesc, PropKey};
use crate::value::JsValue;
use crate::vm::interpreter::{first_arg, FlowError, Interpreter};

fn type_error(message: impl Into<String>) -> FlowError {
    FlowError::Engine(VortexError::TypeError(message.into()))
}

/// Every well-known symbol name, in spec order.
const WELL_KNOWN: &[&str] = &[
    "asyncIterator",
    "hasInstance",
    "isConcatSpreadable",
    "iterator",
    "match",
    "matchAll",
    "replace",
    "search",
    "species",
    "split",
    "toPrimitive",
    "toStringTag",
    "unscopables",
];

/// The symbol behind `this` for `Symbol.prototype` methods:
/// the primitive itself, or the boxed primitive of a wrapper.
fn this_symbol(this: &JsValue, what: &str) -> Result<SymbolData, FlowError> {
    match this {
        JsValue::Symbol(data) => Ok(data.clone()),
        JsValue::Object(obj) | JsValue::Function(obj) => match obj.primitive_value() {
            Some(JsValue::Symbol(data)) => Ok(data),
            _ => Err(type_error(format!(
                "{what} called on incompatible receiver"
            ))),
        },
        _ => Err(type_error(format!(
            "{what} called on incompatible receiver"
        ))),
    }
}

/// Register `Symbol`, `Symbol.prototype`, and the well-known
/// symbols. Runs first in `install_globals`: later builtins
/// look well-known symbols up through the interpreter table.
pub(crate) fn install(interp: &mut Interpreter) {
    // Mint the well-known set and record it in the table.
    let mut well_known_data: Vec<(&'static str, SymbolData)> = Vec::new();
    for name in WELL_KNOWN {
        let value = interp.mint_symbol(Some(format!("Symbol.{name}")));
        let JsValue::Symbol(data) = value.clone() else {
            continue;
        };
        interp.set_well_known_symbol(name, value);
        well_known_data.push((name, data));
    }

    let prototype_obj = JsObject::with_prototype("Symbol", Some(interp.object_prototype_value()));
    let prototype = JsValue::Object(prototype_obj.clone());

    let to_string = interp.make_native("toString", 0, |_interp, this, _a, _n| {
        let data = this_symbol(&this, "Symbol.prototype.toString")?;
        Ok(JsValue::String(data.to_display_string()))
    });
    prototype_obj.define_descriptor(
        "toString",
        PropDesc::data_attrs(to_string, true, false, true),
    );

    let value_of = interp.make_native("valueOf", 0, |_interp, this, _a, _n| {
        let data = this_symbol(&this, "Symbol.prototype.valueOf")?;
        Ok(JsValue::Symbol(data))
    });
    prototype_obj.define_descriptor("valueOf", PropDesc::data_attrs(value_of, true, false, true));

    let description_getter = interp.make_native("get description", 0, |_i, this, _a, _n| {
        let data = this_symbol(&this, "Symbol.prototype.description")?;
        Ok(match data.description() {
            Some(desc) => JsValue::String(desc.to_string()),
            None => JsValue::Undefined,
        })
    });
    prototype_obj.define_descriptor(
        "description",
        PropDesc::accessor(Some(description_getter), None, false, true),
    );

    if let Some(to_prim) = well_known_data
        .iter()
        .find(|(name, _)| *name == "toPrimitive")
    {
        let to_primitive =
            // The hint is never inspected: @@toPrimitive on
            // Symbol.prototype returns the wrapped symbol for
            // any hint, including a missing or invalid one,
            // and never throws RangeError for it.
            interp.make_native("[Symbol.toPrimitive]", 1, |_i, this, _args, _n| {
                let data = this_symbol(&this, "Symbol.prototype[Symbol.toPrimitive]")?;
                Ok(JsValue::Symbol(data))
            });
        prototype_obj.define_descriptor_key(
            &PropKey::Sym(to_prim.1.clone()),
            PropDesc::data_attrs(to_primitive, false, false, true),
        );
    }

    let ctor = interp.make_native("Symbol", 1, |interp, _this, args, is_new| {
        if is_new {
            return Err(type_error("Symbol is not a constructor"));
        }
        let arg = first_arg(&args);
        let description = match &arg {
            JsValue::Undefined => None,
            other => Some(interp.to_js_string(other)?),
        };
        Ok(interp.mint_symbol(description))
    });
    if let Some(obj) = ctor.as_object().cloned() {
        obj.define_descriptor(
            "prototype",
            PropDesc::data_attrs(prototype.clone(), false, false, false),
        );
        // Well-known symbols hang off the constructor under
        // their plain string names (`Symbol.iterator`,
        // `Symbol.toPrimitive`, …): the property *names* are
        // strings, the *values* are the well-known symbols.
        for (name, data) in &well_known_data {
            obj.define_descriptor(
                name,
                PropDesc::data_attrs(JsValue::Symbol(data.clone()), false, false, false),
            );
        }
        let symbol_for = interp.make_native("for", 1, |interp, _this, args, _n| {
            let key = interp.to_js_string(&first_arg(&args))?;
            Ok(interp.symbol_for(&key))
        });
        obj.define_descriptor("for", PropDesc::data_attrs(symbol_for, true, false, true));
        let key_for = interp.make_native("keyFor", 1, |_interp, _this, args, _n| {
            match first_arg(&args) {
                JsValue::Symbol(data) => Ok(match data.registry_key() {
                    Some(key) => JsValue::String(key.to_string()),
                    None => JsValue::Undefined,
                }),
                _ => Err(type_error("Symbol.keyFor requires a Symbol argument")),
            }
        });
        obj.define_descriptor("keyFor", PropDesc::data_attrs(key_for, true, false, true));
    }
    prototype_obj.define_descriptor(
        "constructor",
        PropDesc::data_attrs(ctor.clone(), true, false, true),
    );
    interp.define_global("Symbol", ctor);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval_bool(script: &str) -> bool {
        match crate::vortex_eval(script) {
            Ok(JsValue::Bool(b)) => b,
            other => panic!("expected bool from {script:?}, got {other:?}"),
        }
    }

    #[test]
    fn symbol_basics() {
        assert!(eval_bool("typeof Symbol() === 'symbol'"));
        assert!(eval_bool("Symbol('a') !== Symbol('a')"));
        assert!(eval_bool("var s = Symbol('a'); s === s"));
        assert!(eval_bool("Symbol('a').description === 'a'"));
        assert!(eval_bool("Symbol().description === undefined"));
        assert!(eval_bool("String(Symbol('x')) === 'Symbol(x)'"));
        assert!(eval_bool("Symbol().toString() === 'Symbol()'"));
        assert!(eval_bool("Symbol('x').valueOf().description === 'x'"));
    }

    #[test]
    fn symbol_conversion_errors() {
        // Implicit string conversion of a symbol throws.
        let result = crate::vortex_eval("'' + Symbol('x')");
        assert!(matches!(result, Err(VortexError::TypeError(_))));
        // Number(symbol) throws.
        let result = crate::vortex_eval("Number(Symbol('x'))");
        assert!(matches!(result, Err(VortexError::TypeError(_))));
        // Symbol(symbol) throws.
        let result = crate::vortex_eval("Symbol(Symbol('x'))");
        assert!(matches!(result, Err(VortexError::TypeError(_))));
        // new Symbol() throws.
        let result = crate::vortex_eval("new Symbol('x')");
        assert!(matches!(result, Err(VortexError::TypeError(_))));
        // Symbol.keyFor on a non-symbol throws.
        for script in ["Symbol.keyFor('k')", "Symbol.keyFor(1)", "Symbol.keyFor()"] {
            let result = crate::vortex_eval(script);
            assert!(
                matches!(result, Err(VortexError::TypeError(_))),
                "{script:?} must throw TypeError, got {result:?}"
            );
        }
    }

    #[test]
    fn symbol_registry_and_well_known() {
        assert!(eval_bool("Symbol.for('k') === Symbol.for('k')"));
        assert!(eval_bool("Symbol.keyFor(Symbol.for('k')) === 'k'"));
        assert!(eval_bool("Symbol.keyFor(Symbol('k')) === undefined"));
        assert!(eval_bool("typeof Symbol.iterator === 'symbol'"));
        assert!(eval_bool(
            "Symbol.iterator.description === 'Symbol.iterator'"
        ));
        assert!(eval_bool("Symbol.iterator !== Symbol.asyncIterator"));
        assert!(eval_bool(
            "Object.getPrototypeOf(Symbol()) === Symbol.prototype"
        ));
    }

    #[test]
    fn symbol_keyed_properties() {
        assert!(eval_bool(
            "var s = Symbol('s'); var o = {}; o[s] = 42; o[s] === 42"
        ));
        assert!(eval_bool(
            "var s = Symbol('s'); var o = { [s]: 7 }; o[s] === 7"
        ));
        assert!(eval_bool(
            "var s = Symbol('s'); var o = {}; o[s] = 1; \
             Object.keys(o).length === 0 && Object.getOwnPropertySymbols(o)[0] === s"
        ));
        assert!(eval_bool(
            "var s = Symbol('s'); var o = {}; \
             Object.defineProperty(o, s, { value: 3, enumerable: true }); \
             o[s] === 3 && Reflect.ownKeys(o)[0] === s"
        ));
        assert!(eval_bool(
            "var s = Symbol('s'); var o = {}; o[s] = 1; delete o[s]; !(s in o)"
        ));
        assert!(eval_bool(
            "var s = Symbol('s'); var o = {}; o[s] = 1; o.hasOwnProperty(s)"
        ));
        // String keys and symbol keys never collide.
        assert!(eval_bool(
            "var o = {}; o['Symbol(s)'] = 'str'; o[Symbol('s')] === undefined"
        ));
    }

    #[test]
    fn symbol_to_primitive_protocol() {
        // @@toPrimitive returning a symbol feeds ToPropertyKey.
        assert!(eval_bool(
            "var s = Symbol('s'); var o = {}; \
             o[{ [Symbol.toPrimitive]: function () { return s; } }] = 5; o[s] === 5"
        ));
        // Ordinary @@toPrimitive object conversion.
        let result = crate::vortex_eval(
            "var o = { [Symbol.toPrimitive]: function (hint) { return hint; } }; \
             String(o)",
        )
        .expect("toPrimitive string conversion");
        assert_eq!(result, JsValue::String("string".to_string()));
    }

    #[test]
    fn symbol_prototype_to_primitive_ignores_hint() {
        // Missing, valid and invalid hints all return the
        // symbol itself; no RangeError is ever raised for
        // the hint.
        assert!(eval_bool(
            "var s = Symbol('x'); s[Symbol.toPrimitive]() === s"
        ));
        assert!(eval_bool(
            "var s = Symbol('x'); s[Symbol.toPrimitive]('string') === s \
             && s[Symbol.toPrimitive]('number') === s \
             && s[Symbol.toPrimitive]('default') === s"
        ));
        assert!(eval_bool(
            "var s = Symbol('x'); s[Symbol.toPrimitive]('bogus') === s \
             && s[Symbol.toPrimitive](undefined) === s \
             && s[Symbol.toPrimitive](42) === s"
        ));
        // A wrapper object behaves the same.
        assert!(eval_bool(
            "var s = Symbol('x'); Object(s)[Symbol.toPrimitive]('bogus') === s"
        ));
    }

    #[test]
    fn symbol_prototype_descriptors_are_configurable() {
        assert!(eval_bool(
            "var d = Object.getOwnPropertyDescriptor(Symbol.prototype, 'description'); \
             d.configurable === true && d.enumerable === false \
             && typeof d.get === 'function' && d.set === undefined"
        ));
        assert!(eval_bool(
            "var d = Object.getOwnPropertyDescriptor(Symbol.prototype, Symbol.toPrimitive); \
             d.configurable === true && d.enumerable === false && d.writable === false"
        ));
    }
}
