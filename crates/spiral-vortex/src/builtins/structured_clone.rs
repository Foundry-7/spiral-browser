//! `structuredClone` (HTML structured serialization, the
//! ECMAScript-visible subset this engine can represent).
//!
//! Plain objects, arrays, boxed wrappers and Error objects are
//! deep-cloned preserving prototype links, property order,
//! shared references and cycles (via an identity memo).
//! Functions, Promises, Proxies, Symbols and BigInts are not
//! cloneable and raise a TypeError (`DataCloneError` in browsers).

use crate::error::VortexError;
use crate::value::object::{JsObject, PropDesc};
use crate::value::JsValue;
use crate::vm::interpreter::{first_arg, FlowError, Interpreter};
use std::collections::HashMap;

fn data_clone_error(message: &str) -> FlowError {
    FlowError::Engine(VortexError::TypeError(message.to_string()))
}

/// Deep-clone a value, preserving sharing and cycles.
pub(crate) fn structured_clone_value(
    interp: &mut Interpreter,
    value: &JsValue,
) -> Result<JsValue, FlowError> {
    let mut memo: HashMap<usize, JsValue> = HashMap::new();
    clone_inner(interp, value, &mut memo)
}

fn clone_inner(
    interp: &mut Interpreter,
    value: &JsValue,
    memo: &mut HashMap<usize, JsValue>,
) -> Result<JsValue, FlowError> {
    match value {
        JsValue::Undefined
        | JsValue::Null
        | JsValue::Bool(_)
        | JsValue::Number(_)
        | JsValue::String(_) => Ok(value.clone()),
        JsValue::Symbol(_) => Err(data_clone_error("Symbol could not be cloned")),
        JsValue::BigInt => Err(data_clone_error("BigInt could not be cloned")),
        JsValue::Object(obj) | JsValue::Function(obj) => clone_object(interp, obj, value, memo),
    }
}

fn clone_object(
    interp: &mut Interpreter,
    obj: &JsObject,
    original: &JsValue,
    memo: &mut HashMap<usize, JsValue>,
) -> Result<JsValue, FlowError> {
    if obj.proxy().is_some() {
        return Err(data_clone_error("Proxy could not be cloned"));
    }
    if obj.has_promise_state() {
        return Err(data_clone_error("Promise could not be cloned"));
    }
    if obj.callable().is_some() {
        return Err(data_clone_error("Function could not be cloned"));
    }
    let id = obj.identity_id();
    if let Some(existing) = memo.get(&id) {
        return Ok(existing.clone());
    }
    let prototype = obj.prototype_value();
    let clone = JsObject::with_prototype(obj.class(), prototype);
    if let Some(primitive) = obj.primitive_value() {
        clone.set_primitive_value(primitive);
    }
    let clone_value = match original {
        JsValue::Function(_) => JsValue::Function(clone.clone()),
        _ => JsValue::Object(clone.clone()),
    };
    memo.insert(id, clone_value.clone());

    if obj.class() == "Array" {
        let length = match obj.get_own("length") {
            Some(JsValue::Number(n)) => n as usize,
            _ => 0,
        };
        for index in 0..length {
            if let Some(desc) = obj.own_descriptor(&index.to_string()) {
                if desc.is_enumerable() {
                    let item = clone_inner(
                        interp,
                        &desc.data_value().unwrap_or(JsValue::Undefined),
                        memo,
                    )?;
                    clone.set(index.to_string(), item);
                }
            }
        }
        clone.define_descriptor(
            "length",
            PropDesc::data_attrs(JsValue::Number(length as f64), true, false, true),
        );
        // Extra enumerable own properties beyond indices/length.
        for key in obj.own_enumerable_keys() {
            if key == "length" || key.parse::<usize>().is_ok() {
                continue;
            }
            copy_enumerable(interp, obj, &clone, &key, memo)?;
        }
        return Ok(clone_value);
    }

    for desc_entry in obj.descriptors() {
        let (key, desc) = desc_entry;
        if !desc.is_enumerable() {
            continue;
        }
        copy_enumerable(interp, obj, &clone, &key, memo)?;
    }
    Ok(clone_value)
}

fn copy_enumerable(
    interp: &mut Interpreter,
    source: &JsObject,
    target: &JsObject,
    key: &str,
    memo: &mut HashMap<usize, JsValue>,
) -> Result<(), FlowError> {
    let desc = source
        .own_descriptor(key)
        .ok_or_else(|| data_clone_error("property disappeared during clone"))?;
    let cloned_value = if desc.is_accessor() {
        // Serialisation reads through getters.
        let source_value = JsValue::Object(source.clone());
        let value = interp.get_property(&source_value, key)?;
        clone_inner(interp, &value, memo)?
    } else {
        clone_inner(
            interp,
            &desc.data_value().unwrap_or(JsValue::Undefined),
            memo,
        )?
    };
    target.define_descriptor(key, PropDesc::data_attrs(cloned_value, true, true, true));
    Ok(())
}

/// Register the `structuredClone` global.
pub(crate) fn install(interp: &mut Interpreter) {
    let clone_fn = interp.make_native("structuredClone", 1, |interp, _this, args, _is_new| {
        let value = first_arg(&args);
        if let Some(options) = args.get(1) {
            if !matches!(options, JsValue::Undefined) {
                if !options.is_object() {
                    return Err(data_clone_error(
                        "structuredClone options must be an object",
                    ));
                }
                let transfer = interp.get_property(options, "transfer")?;
                if !matches!(transfer, JsValue::Undefined) {
                    let transferred = interp.iterable_values(&transfer)?;
                    if !transferred.is_empty() {
                        return Err(data_clone_error(
                            "structuredClone transfer is not supported by this engine",
                        ));
                    }
                }
            }
        }
        structured_clone_value(interp, &value)
    });
    interp.define_global("structuredClone", clone_fn);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clone_deep_and_cycles() {
        let result = crate::vortex_eval(
            "var o = { nested: { n: 1 } }; o.self = o; \
             var c = structuredClone(o); \
             c.nested.n = 99; \
             (o.nested.n === 1) && (c.self === c) && (c !== o)",
        )
        .expect("structuredClone cycle script");
        assert_eq!(result, JsValue::Bool(true));
    }

    #[test]
    fn test_clone_shared_references() {
        let result = crate::vortex_eval(
            "var shared = { v: 7 }; \
             var c = structuredClone({ a: shared, b: shared }); \
             c.a === c.b && c.a !== shared",
        )
        .expect("structuredClone sharing script");
        assert_eq!(result, JsValue::Bool(true));
    }

    #[test]
    fn test_clone_rejects_functions() {
        let result = crate::vortex_eval("structuredClone(function () { return 1; })");
        assert!(matches!(result, Err(VortexError::TypeError(_))));
    }

    #[test]
    fn test_clone_array_and_prototype() {
        let result = crate::vortex_eval(
            "function Box(v) { this.v = v; } \
             Box.prototype.get = function () { return this.v; }; \
             var c = structuredClone(new Box(5)); \
             (c instanceof Box) && c.get() === 5 && Array.isArray(structuredClone([1, 2]))",
        )
        .expect("structuredClone prototype script");
        assert_eq!(result, JsValue::Bool(true));
    }
}
