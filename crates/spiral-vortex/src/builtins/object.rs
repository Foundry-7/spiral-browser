//! `Object` builtin — `Object.keys`, `Object.values`,
//! `Object.entries`, `Object.assign`, `Object.create`,
//! `Object.defineProperty`, `Object.freeze`, and friends.
//!
//! The Rust-side helpers in this module operate on raw property
//! storage for builders and tests; the script-visible statics
//! registered by [`install`] run through the interpreter so
//! getters, setters and Proxy traps are honoured.

use crate::error::VortexError;
use crate::value::object::{JsObject, PropDesc, PropKey};
use crate::value::JsValue;
use crate::vm::interpreter::{first_arg, FlowError, Interpreter};

/// Object.keys(obj) — returns own enumerable string-keyed property names.
pub fn keys(obj: &JsObject) -> Vec<String> {
    obj.own_enumerable_keys()
}

/// Object.values(obj) — returns own enumerable string-keyed data values.
pub fn values(obj: &JsObject) -> Vec<JsValue> {
    obj.descriptors()
        .into_iter()
        .filter(|(_, desc)| desc.is_enumerable())
        .filter_map(|(_, desc)| desc.data_value())
        .collect()
}

/// Object.entries(obj) — returns `[[key, value]]` pairs.
pub fn entries(obj: &JsObject) -> Vec<(String, JsValue)> {
    obj.descriptors()
        .into_iter()
        .filter(|(_, desc)| desc.is_enumerable())
        .filter_map(|(key, desc)| desc.data_value().map(|v| (key, v)))
        .collect()
}

/// Object.assign(target, ...sources) — shallow copy enumerable own
/// data properties (the script-visible `Object.assign` goes
/// through the interpreter and honours getters/setters).
pub fn assign(target: &JsObject, sources: &[&JsObject]) {
    for source in sources {
        for (key, value) in entries(source) {
            target.set(key, value);
        }
    }
}

/// Object.create(proto) — create an object with the given prototype.
pub fn create(proto: Option<JsValue>) -> JsObject {
    JsObject::with_prototype("Object", proto)
}

/// Object.freeze(obj) — make every own property non-writable and
/// non-configurable, then prevent extensions.
pub fn freeze(obj: &JsObject) {
    let snapshot = obj.all_descriptors();
    for (key, mut desc) in snapshot {
        desc.freeze_attrs();
        obj.define_descriptor_key(&key, desc);
    }
    obj.set_extensible(false);
}

/// Object.seal(obj) — make every own property non-configurable,
/// then prevent extensions.
pub fn seal(obj: &JsObject) {
    let snapshot = obj.all_descriptors();
    for (key, mut desc) in snapshot {
        desc.seal_attrs();
        obj.define_descriptor_key(&key, desc);
    }
    obj.set_extensible(false);
}

fn type_error(message: impl Into<String>) -> FlowError {
    FlowError::Engine(VortexError::TypeError(message.into()))
}

pub(crate) fn require_object(
    interp: &mut Interpreter,
    value: &JsValue,
    what: &str,
) -> Result<JsValue, FlowError> {
    match value {
        JsValue::Object(_) | JsValue::Function(_) => Ok(value.clone()),
        JsValue::String(_) => {
            let proto = interp.ctor_prototype("String");
            let obj = JsObject::with_prototype("String", Some(proto));
            obj.set_primitive_value(value.clone());
            Ok(JsValue::Object(obj))
        }
        JsValue::Number(_) => {
            let proto = interp.ctor_prototype("Number");
            let obj = JsObject::with_prototype("Number", Some(proto));
            obj.set_primitive_value(value.clone());
            Ok(JsValue::Object(obj))
        }
        JsValue::Bool(_) => {
            let proto = interp.ctor_prototype("Boolean");
            let obj = JsObject::with_prototype("Boolean", Some(proto));
            obj.set_primitive_value(value.clone());
            Ok(JsValue::Object(obj))
        }
        JsValue::Undefined => Err(type_error(format!(
            "Cannot convert undefined or null to object ({what})"
        ))),
        JsValue::Null => Err(type_error(format!(
            "Cannot convert undefined or null to object ({what})"
        ))),
        JsValue::Symbol(_) => {
            let proto = interp.ctor_prototype("Symbol");
            let obj = JsObject::with_prototype("Symbol", Some(proto));
            obj.set_primitive_value(value.clone());
            Ok(JsValue::Object(obj))
        }
        JsValue::BigInt => Err(type_error(format!(
            "Cannot convert a BigInt value to an object ({what})"
        ))),
    }
}

fn define_static(obj: &JsObject, name: &str, value: JsValue) {
    obj.define_descriptor(name, PropDesc::data_attrs(value, true, false, true));
}

/// The internal class tags for the error constructors and
/// their prototypes. An object carrying `[[ErrorData]]`
/// reports the builtin tag `"Error"` whatever its class; an
/// error-class object without the slot (the error prototype
/// objects) reports `"Object"` (see `toString` below).
fn is_error_class(class: &str) -> bool {
    matches!(
        class,
        "Error"
            | "EvalError"
            | "RangeError"
            | "ReferenceError"
            | "SyntaxError"
            | "TypeError"
            | "URIError"
            | "AggregateError"
    )
}

/// Register the `Object` constructor, `Object.prototype` methods
/// and statics into the global environment.
pub(crate) fn install(interp: &mut Interpreter) {
    let object_prototype = interp.object_prototype_value();

    let to_string = interp.make_native("toString", 0, |interp, this, _args, _is_new| {
        // Builtin tag from internal slots (approximated by the
        // class tag, with the `[[ErrorData]]` refinement:
        // carriers report "Error", and error prototype
        // objects, which carry no ErrorData, report "Object",
        // not their error class name).
        let builtin_tag = match &this {
            JsValue::Undefined => "Undefined".to_string(),
            JsValue::Null => "Null".to_string(),
            JsValue::Bool(_) => "Boolean".to_string(),
            JsValue::Number(_) => "Number".to_string(),
            JsValue::String(_) => "String".to_string(),
            JsValue::Object(obj) | JsValue::Function(obj) => {
                if let Some(slot) = obj.proxy() {
                    match slot.target.as_object() {
                        Some(target) => target.class().to_string(),
                        None => "Object".to_string(),
                    }
                } else if obj.has_error_data() {
                    // Any [[ErrorData]] carrier — including
                    // TypeError/RangeError/... instances —
                    // reports "Error", never its class name.
                    "Error".to_string()
                } else if is_error_class(obj.class()) {
                    // Error prototype objects carry no
                    // [[ErrorData]] slot.
                    "Object".to_string()
                } else if obj.class() == "Symbol" {
                    // "Symbol" only when the object wraps a
                    // Symbol primitive ([[SymbolData]]);
                    // Symbol.prototype itself reports "Object".
                    match obj.primitive_value() {
                        Some(JsValue::Symbol(_)) => "Symbol".to_string(),
                        _ => "Object".to_string(),
                    }
                } else {
                    obj.class().to_string()
                }
            }
            JsValue::Symbol(_) => "Symbol".to_string(),
            JsValue::BigInt => "BigInt".to_string(),
        };
        // @@toStringTag override: a string tag wins; anything
        // else falls back to the builtin tag.
        let tag = if this.is_object() {
            match interp.well_known_key("toStringTag") {
                Some(key) => match interp.get_property_key(&this, &key)? {
                    JsValue::String(s) => s,
                    _ => builtin_tag,
                },
                None => builtin_tag,
            }
        } else {
            builtin_tag
        };
        Ok(JsValue::String(format!("[object {tag}]")))
    });
    let value_of = interp.make_native("valueOf", 0, |_interp, this, _args, _is_new| {
        if matches!(this, JsValue::Undefined | JsValue::Null) {
            return Err(type_error(
                "Object.prototype.valueOf called on null or undefined",
            ));
        }
        Ok(this)
    });
    let has_own_property =
        interp.make_native("hasOwnProperty", 1, |interp, this, args, _is_new| {
            if matches!(this, JsValue::Undefined | JsValue::Null) {
                return Err(type_error("Cannot convert undefined or null to object"));
            }
            let key_value = first_arg(&args);
            let key = interp.to_property_key(&key_value)?;
            Ok(JsValue::Bool(interp.has_own_property_key(&this, &key)?))
        });
    if let Some(proto) = object_prototype.as_object() {
        proto.define_descriptor(
            "toString",
            PropDesc::data_attrs(to_string, true, false, true),
        );
        proto.define_descriptor("valueOf", PropDesc::data_attrs(value_of, true, false, true));
        proto.define_descriptor(
            "hasOwnProperty",
            PropDesc::data_attrs(has_own_property, true, false, true),
        );
    }

    let object_ctor = interp.make_native("Object", 1, |interp, _this, args, _is_new| {
        let arg = first_arg(&args);
        match &arg {
            JsValue::Undefined | JsValue::Null => {
                Ok(interp.create_object("Object", Some(interp.object_prototype_value())))
            }
            JsValue::Object(_) | JsValue::Function(_) => Ok(arg),
            _ => require_object(interp, &arg, "Object constructor"),
        }
    });
    if let Some(obj) = object_ctor.as_object().cloned() {
        obj.define_descriptor(
            "prototype",
            PropDesc::data_attrs(object_prototype.clone(), true, false, false),
        );
        if let Some(proto) = object_prototype.as_object() {
            proto.define_descriptor(
                "constructor",
                PropDesc::data_attrs(object_ctor.clone(), true, false, true),
            );
        }
    }
    interp.define_global("Object", object_ctor.clone());
    let Some(ctor_obj) = object_ctor.as_object().cloned() else {
        return;
    };

    let keys_fn = interp.make_native("keys", 1, |interp, _this, args, _is_new| {
        let target = first_arg(&args);
        match &target {
            JsValue::Undefined | JsValue::Null => {
                return Err(type_error("Cannot convert undefined or null to object"))
            }
            _ => {}
        }
        let keys = interp.enumerable_own_keys(&target)?;
        Ok(interp.create_array(keys.into_iter().map(JsValue::String).collect()))
    });
    define_static(&ctor_obj, "keys", keys_fn);

    let values_fn = interp.make_native("values", 1, |interp, _this, args, _is_new| {
        let target = first_arg(&args);
        if matches!(target, JsValue::Undefined | JsValue::Null) {
            return Err(type_error("Cannot convert undefined or null to object"));
        }
        let mut out = Vec::new();
        for key in interp.enumerable_own_keys(&target.clone())? {
            out.push(interp.get_property(&target, &key)?);
        }
        Ok(interp.create_array(out))
    });
    define_static(&ctor_obj, "values", values_fn);

    let entries_fn = interp.make_native("entries", 1, |interp, _this, args, _is_new| {
        let target = first_arg(&args);
        if matches!(target, JsValue::Undefined | JsValue::Null) {
            return Err(type_error("Cannot convert undefined or null to object"));
        }
        let mut out = Vec::new();
        for key in interp.enumerable_own_keys(&target.clone())? {
            let value = interp.get_property(&target, &key)?;
            out.push(interp.create_array(vec![JsValue::String(key), value]));
        }
        Ok(interp.create_array(out))
    });
    define_static(&ctor_obj, "entries", entries_fn);

    let assign_fn = interp.make_native("assign", 2, |interp, _this, args, _is_new| {
        let target_arg = first_arg(&args);
        if matches!(target_arg, JsValue::Undefined | JsValue::Null) {
            return Err(type_error("Cannot convert undefined or null to object"));
        }
        let target = require_object(interp, &target_arg, "Object.assign target")?;
        for source in args.iter().skip(1) {
            if matches!(source, JsValue::Undefined | JsValue::Null) {
                continue;
            }
            let source_obj = require_object(interp, source, "Object.assign source")?;
            for key in interp.enumerable_own_keys_all(&source_obj.clone())? {
                let value = interp.get_property_key(&source_obj, &key)?;
                if !interp.set_property_key(&target, &key, value)? {
                    return Err(type_error(format!(
                        "Cannot assign to read only property '{}'",
                        key.label()
                    )));
                }
            }
        }
        Ok(target)
    });
    define_static(&ctor_obj, "assign", assign_fn);

    let create_fn = interp.make_native("create", 2, |interp, _this, args, _is_new| {
        let proto_arg = first_arg(&args);
        let prototype = match &proto_arg {
            JsValue::Undefined => {
                return Err(type_error("Object prototype may only be an Object or null"))
            }
            JsValue::Null => None,
            JsValue::Object(_) | JsValue::Function(_) => Some(proto_arg.clone()),
            _ => return Err(type_error("Object prototype may only be an Object or null")),
        };
        let obj = interp.create_object("Object", prototype);
        if let Some(props) = args.get(1) {
            if !matches!(props, JsValue::Undefined) {
                if !props.is_object() {
                    return Err(type_error(
                        "Object.create properties argument must be an object",
                    ));
                }
                define_properties(interp, &obj, props)?;
            }
        }
        Ok(obj)
    });
    define_static(&ctor_obj, "create", create_fn);

    let define_property_fn =
        interp.make_native("defineProperty", 3, |interp, _this, args, _is_new| {
            let target = args.first().cloned().unwrap_or(JsValue::Undefined);
            if !target.is_object() {
                return Err(type_error("Object.defineProperty called on non-object"));
            }
            let key_value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
            let key = interp.to_property_key(&key_value)?;
            let desc = args.get(2).cloned().unwrap_or(JsValue::Undefined);
            if !desc.is_object() {
                return Err(type_error("Property description must be an object"));
            }
            if !interp.define_property_from_object_key(&target, &key, &desc)? {
                return Err(type_error(format!(
                    "Cannot define property {}",
                    key.label()
                )));
            }
            Ok(target)
        });
    define_static(&ctor_obj, "defineProperty", define_property_fn);

    let define_properties_fn =
        interp.make_native("defineProperties", 2, |interp, _this, args, _is_new| {
            let target = args.first().cloned().unwrap_or(JsValue::Undefined);
            if !target.is_object() {
                return Err(type_error("Object.defineProperties called on non-object"));
            }
            let props = args.get(1).cloned().unwrap_or(JsValue::Undefined);
            if !props.is_object() {
                return Err(type_error(
                    "Object.defineProperties properties must be an object",
                ));
            }
            define_properties(interp, &target, &props)?;
            Ok(target)
        });
    define_static(&ctor_obj, "defineProperties", define_properties_fn);

    let get_own_descriptor_fn = interp.make_native(
        "getOwnPropertyDescriptor",
        2,
        |interp, _this, args, _is_new| {
            let target = args.first().cloned().unwrap_or(JsValue::Undefined);
            if matches!(target, JsValue::Undefined | JsValue::Null) {
                return Err(type_error("Cannot convert undefined or null to object"));
            }
            let key_value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
            let key = interp.to_property_key(&key_value)?;
            match interp.get_own_property_descriptor_key(&target, &key)? {
                Some(desc) => Ok(interp.descriptor_to_object(&desc)),
                None => Ok(JsValue::Undefined),
            }
        },
    );
    define_static(&ctor_obj, "getOwnPropertyDescriptor", get_own_descriptor_fn);

    let get_prototype_of_fn =
        interp.make_native("getPrototypeOf", 1, |interp, _this, args, _is_new| {
            let target = first_arg(&args);
            interp.get_prototype_of(&target)
        });
    define_static(&ctor_obj, "getPrototypeOf", get_prototype_of_fn);

    let set_prototype_of_fn =
        interp.make_native("setPrototypeOf", 2, |interp, _this, args, _is_new| {
            let target = args.first().cloned().unwrap_or(JsValue::Undefined);
            if !target.is_object() {
                return Err(type_error("Object.setPrototypeOf called on non-object"));
            }
            let proto = args.get(1).cloned().unwrap_or(JsValue::Undefined);
            let proto_opt = match &proto {
                JsValue::Null => None,
                JsValue::Object(_) | JsValue::Function(_) => Some(proto.clone()),
                _ => return Err(type_error("Object prototype may only be an Object or null")),
            };
            if !interp.set_prototype_of(&target, proto_opt)? {
                return Err(type_error("Object prototype may only be an Object or null"));
            }
            Ok(target)
        });
    define_static(&ctor_obj, "setPrototypeOf", set_prototype_of_fn);

    let get_own_names_fn =
        interp.make_native("getOwnPropertyNames", 1, |interp, _this, args, _is_new| {
            let target = first_arg(&args);
            if matches!(target, JsValue::Undefined | JsValue::Null) {
                return Err(type_error("Cannot convert undefined or null to object"));
            }
            let names = interp.own_property_keys(&target)?;
            Ok(interp.create_array(names.into_iter().map(JsValue::String).collect()))
        });
    define_static(&ctor_obj, "getOwnPropertyNames", get_own_names_fn);

    let get_own_symbols_fn = interp.make_native(
        "getOwnPropertySymbols",
        1,
        |interp, _this, args, _is_new| {
            let target = first_arg(&args);
            if matches!(target, JsValue::Undefined | JsValue::Null) {
                return Err(type_error("Cannot convert undefined or null to object"));
            }
            let symbols: Vec<JsValue> = interp
                .own_property_keys_all(&target)?
                .into_iter()
                .filter_map(|key| match key {
                    PropKey::Sym(data) => Some(JsValue::Symbol(data)),
                    PropKey::Str(_) => None,
                })
                .collect();
            Ok(interp.create_array(symbols))
        },
    );
    define_static(&ctor_obj, "getOwnPropertySymbols", get_own_symbols_fn);

    let freeze_fn = interp.make_native("freeze", 1, |interp, _this, args, _is_new| {
        let target = first_arg(&args);
        if !target.is_object() {
            return Ok(target);
        }
        // Proxy-aware freeze: prevent extensions, then redefine
        // each own property as non-configurable (and
        // non-writable for data properties).
        interp.prevent_extensions_of(&target)?;
        for key in interp.own_property_keys_all(&target.clone())? {
            if let Some(desc) = interp.get_own_property_descriptor_key(&target, &key)? {
                let frozen = freeze_descriptor(&desc);
                let desc_obj = interp.descriptor_to_object(&frozen);
                interp.define_property_from_object_key(&target, &key, &desc_obj)?;
            }
        }
        Ok(target)
    });
    define_static(&ctor_obj, "freeze", freeze_fn);

    let seal_fn = interp.make_native("seal", 1, |interp, _this, args, _is_new| {
        let target = first_arg(&args);
        if !target.is_object() {
            return Ok(target);
        }
        interp.prevent_extensions_of(&target)?;
        for key in interp.own_property_keys_all(&target.clone())? {
            if let Some(desc) = interp.get_own_property_descriptor_key(&target, &key)? {
                let sealed = seal_descriptor(&desc);
                let desc_obj = interp.descriptor_to_object(&sealed);
                interp.define_property_from_object_key(&target, &key, &desc_obj)?;
            }
        }
        Ok(target)
    });
    define_static(&ctor_obj, "seal", seal_fn);

    let prevent_extensions_fn =
        interp.make_native("preventExtensions", 1, |interp, _this, args, _is_new| {
            let target = first_arg(&args);
            if !target.is_object() {
                return Ok(target);
            }
            interp.prevent_extensions_of(&target)?;
            Ok(target)
        });
    define_static(&ctor_obj, "preventExtensions", prevent_extensions_fn);

    let is_frozen_fn = interp.make_native("isFrozen", 1, |interp, _this, args, _is_new| {
        let target = first_arg(&args);
        if !target.is_object() {
            return Ok(JsValue::Bool(true));
        }
        if interp.is_extensible_of(&target)? {
            return Ok(JsValue::Bool(false));
        }
        for key in interp.own_property_keys_all(&target.clone())? {
            if let Some(desc) = interp.get_own_property_descriptor_key(&target, &key)? {
                if desc.is_configurable() {
                    return Ok(JsValue::Bool(false));
                }
                if desc.is_writable() {
                    return Ok(JsValue::Bool(false));
                }
            }
        }
        Ok(JsValue::Bool(true))
    });
    define_static(&ctor_obj, "isFrozen", is_frozen_fn);

    let is_sealed_fn = interp.make_native("isSealed", 1, |interp, _this, args, _is_new| {
        let target = first_arg(&args);
        if !target.is_object() {
            return Ok(JsValue::Bool(true));
        }
        if interp.is_extensible_of(&target)? {
            return Ok(JsValue::Bool(false));
        }
        for key in interp.own_property_keys_all(&target.clone())? {
            if let Some(desc) = interp.get_own_property_descriptor_key(&target, &key)? {
                if desc.is_configurable() {
                    return Ok(JsValue::Bool(false));
                }
            }
        }
        Ok(JsValue::Bool(true))
    });
    define_static(&ctor_obj, "isSealed", is_sealed_fn);

    let is_extensible_fn = interp.make_native("isExtensible", 1, |interp, _this, args, _is_new| {
        let target = first_arg(&args);
        if !target.is_object() {
            return Ok(JsValue::Bool(false));
        }
        Ok(JsValue::Bool(interp.is_extensible_of(&target)?))
    });
    define_static(&ctor_obj, "isExtensible", is_extensible_fn);

    let from_entries_fn = interp.make_native("fromEntries", 1, |interp, _this, args, _is_new| {
        let iterable = first_arg(&args);
        let entries = interp.iterable_values(&iterable)?;
        let obj = interp.create_object("Object", Some(interp.object_prototype_value()));
        for entry in entries {
            let pair = interp.iterable_values(&entry)?;
            let key_value = pair.first().cloned().unwrap_or(JsValue::Undefined);
            let key = interp.to_property_key(&key_value)?;
            let value = pair.get(1).cloned().unwrap_or(JsValue::Undefined);
            interp.set_property_key(&obj, &key, value)?;
        }
        Ok(obj)
    });
    define_static(&ctor_obj, "fromEntries", from_entries_fn);
}

fn define_properties(
    interp: &mut Interpreter,
    target: &JsValue,
    props: &JsValue,
) -> Result<(), FlowError> {
    for key in interp.enumerable_own_keys_all(props)? {
        let desc = interp.get_property_key(props, &key)?;
        if !desc.is_object() {
            return Err(type_error("Property description must be an object"));
        }
        if !interp.define_property_from_object_key(target, &key, &desc)? {
            return Err(type_error(format!(
                "Cannot define property {}",
                key.label()
            )));
        }
    }
    Ok(())
}

fn freeze_descriptor(desc: &PropDesc) -> PropDesc {
    if desc.is_accessor() {
        PropDesc::accessor(desc.getter(), desc.setter(), desc.is_enumerable(), false)
    } else {
        PropDesc::data_attrs(
            desc.data_value().unwrap_or(JsValue::Undefined),
            false,
            desc.is_enumerable(),
            false,
        )
    }
}

fn seal_descriptor(desc: &PropDesc) -> PropDesc {
    if desc.is_accessor() {
        PropDesc::accessor(desc.getter(), desc.setter(), desc.is_enumerable(), false)
    } else {
        PropDesc::data_attrs(
            desc.data_value().unwrap_or(JsValue::Undefined),
            desc.is_writable(),
            desc.is_enumerable(),
            false,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_keys_values_entries() {
        let obj = JsObject::new("Object");
        obj.set("a", JsValue::Number(1.0));
        obj.set("b", JsValue::Number(2.0));

        let mut k = keys(&obj);
        k.sort();
        assert_eq!(k, vec!["a".to_string(), "b".to_string()]);

        assert_eq!(entries(&obj).len(), 2);
        assert_eq!(values(&obj).len(), 2);
    }

    #[test]
    fn test_assign() {
        let target = JsObject::new("Object");
        let source = JsObject::new("Object");
        source.set("x", JsValue::Number(42.0));
        assign(&target, &[&source]);
        assert_eq!(target.get("x"), Some(JsValue::Number(42.0)));
    }

    #[test]
    fn test_freeze_blocks_redefine() {
        let result = crate::vortex_eval("var o = { x: 1 }; Object.freeze(o); o.x = 2; o.x")
            .expect("freeze script");
        assert_eq!(result, JsValue::Number(1.0));
    }

    fn eval_str(script: &str) -> String {
        match crate::vortex_eval(script) {
            Ok(JsValue::String(s)) => s,
            other => panic!("expected string from {script:?}, got {other:?}"),
        }
    }

    #[test]
    fn object_to_string_error_and_symbol_tags() {
        // Any [[ErrorData]] carrier reports "Error", even
        // error-subclass instances.
        for script in [
            "Object.prototype.toString.call(new Error())",
            "Object.prototype.toString.call(new TypeError())",
            "Object.prototype.toString.call(new RangeError())",
        ] {
            assert_eq!(eval_str(script), "[object Error]", "{script:?}");
        }
        // Error prototypes carry no [[ErrorData]] slot.
        for script in [
            "Object.prototype.toString.call(Error.prototype)",
            "Object.prototype.toString.call(TypeError.prototype)",
        ] {
            assert_eq!(eval_str(script), "[object Object]", "{script:?}");
        }
        // "Symbol" only for a Symbol primitive or a wrapper
        // around one; Symbol.prototype itself is plain.
        assert_eq!(
            eval_str("Object.prototype.toString.call(Symbol('x'))"),
            "[object Symbol]"
        );
        assert_eq!(
            eval_str("Object.prototype.toString.call(Object(Symbol('x')))"),
            "[object Symbol]"
        );
        assert_eq!(
            eval_str("Object.prototype.toString.call(Symbol.prototype)"),
            "[object Object]"
        );
    }
}
