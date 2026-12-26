//! `Reflect` builtin: every operation delegates to the same
//! Proxy-aware machinery the interpreter uses for the
//! corresponding syntax, so traps fire identically through
//! `Reflect.x` and through ordinary operators.

use crate::error::VortexError;
use crate::value::object::{JsObject, PropDesc};
use crate::value::JsValue;
use crate::vm::interpreter::{first_arg, FlowError, Interpreter};

fn type_error(message: impl Into<String>) -> FlowError {
    FlowError::Engine(VortexError::TypeError(message.into()))
}

fn define(obj: &JsObject, name: &str, value: JsValue) {
    obj.define_descriptor(name, PropDesc::data_attrs(value, true, false, true));
}

fn require_object(value: &JsValue, what: &str) -> Result<JsValue, FlowError> {
    if value.is_object() {
        Ok(value.clone())
    } else {
        Err(type_error(format!("{what} called on non-object")))
    }
}

/// Register the `Reflect` object.
pub(crate) fn install(interp: &mut Interpreter) {
    let obj = JsObject::with_prototype("Reflect", Some(interp.object_prototype_value()));

    let get_fn = interp.make_native("get", 2, |interp, _t, args, _n| {
        let target = require_object(&first_arg(&args), "Reflect.get")?;
        let key_value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let key = interp.to_property_key(&key_value)?;
        let receiver = args.get(2).cloned().unwrap_or_else(|| target.clone());
        interp.get_with_receiver_key(&target, &key, receiver)
    });
    define(&obj, "get", get_fn);

    let set_fn = interp.make_native("set", 3, |interp, _t, args, _n| {
        let target = require_object(&first_arg(&args), "Reflect.set")?;
        let key_value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let key = interp.to_property_key(&key_value)?;
        let value = args.get(2).cloned().unwrap_or(JsValue::Undefined);
        let receiver = args.get(3).cloned().unwrap_or_else(|| target.clone());
        Ok(JsValue::Bool(
            interp.set_with_receiver_key(&target, &key, value, receiver)?,
        ))
    });
    define(&obj, "set", set_fn);

    let has_fn = interp.make_native("has", 2, |interp, _t, args, _n| {
        let target = require_object(&first_arg(&args), "Reflect.has")?;
        let key_value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let key = interp.to_property_key(&key_value)?;
        Ok(JsValue::Bool(interp.has_property_key(&target, &key)?))
    });
    define(&obj, "has", has_fn);

    let delete_fn = interp.make_native("deleteProperty", 2, |interp, _t, args, _n| {
        let target = require_object(&first_arg(&args), "Reflect.deleteProperty")?;
        let key_value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let key = interp.to_property_key(&key_value)?;
        Ok(JsValue::Bool(interp.delete_property_key(&target, &key)?))
    });
    define(&obj, "deleteProperty", delete_fn);

    let own_keys_fn = interp.make_native("ownKeys", 1, |interp, _t, args, _n| {
        let target = require_object(&first_arg(&args), "Reflect.ownKeys")?;
        let keys = interp.own_property_keys_all(&target)?;
        Ok(interp.create_array(keys.into_iter().map(|key| key.to_value()).collect()))
    });
    define(&obj, "ownKeys", own_keys_fn);

    let get_proto_fn = interp.make_native("getPrototypeOf", 1, |interp, _t, args, _n| {
        let target = require_object(&first_arg(&args), "Reflect.getPrototypeOf")?;
        interp.get_prototype_of(&target)
    });
    define(&obj, "getPrototypeOf", get_proto_fn);

    let set_proto_fn = interp.make_native("setPrototypeOf", 2, |interp, _t, args, _n| {
        let target = require_object(&first_arg(&args), "Reflect.setPrototypeOf")?;
        let proto = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let proto_opt = match &proto {
            JsValue::Null => None,
            JsValue::Object(_) | JsValue::Function(_) => Some(proto.clone()),
            _ => return Ok(JsValue::Bool(false)),
        };
        Ok(JsValue::Bool(interp.set_prototype_of(&target, proto_opt)?))
    });
    define(&obj, "setPrototypeOf", set_proto_fn);

    let is_extensible_fn = interp.make_native("isExtensible", 1, |interp, _t, args, _n| {
        let target = require_object(&first_arg(&args), "Reflect.isExtensible")?;
        Ok(JsValue::Bool(interp.is_extensible_of(&target)?))
    });
    define(&obj, "isExtensible", is_extensible_fn);

    let prevent_fn = interp.make_native("preventExtensions", 1, |interp, _t, args, _n| {
        let target = require_object(&first_arg(&args), "Reflect.preventExtensions")?;
        Ok(JsValue::Bool(interp.prevent_extensions_of(&target)?))
    });
    define(&obj, "preventExtensions", prevent_fn);

    let define_fn = interp.make_native("defineProperty", 3, |interp, _t, args, _n| {
        let target = require_object(&first_arg(&args), "Reflect.defineProperty")?;
        let key_value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let key = interp.to_property_key(&key_value)?;
        let desc = args.get(2).cloned().unwrap_or(JsValue::Undefined);
        if !desc.is_object() {
            return Err(type_error("Property description must be an object"));
        }
        Ok(JsValue::Bool(
            interp.define_property_from_object_key(&target, &key, &desc)?,
        ))
    });
    define(&obj, "defineProperty", define_fn);

    let get_desc_fn = interp.make_native("getOwnPropertyDescriptor", 2, |interp, _t, args, _n| {
        let target = require_object(&first_arg(&args), "Reflect.getOwnPropertyDescriptor")?;
        let key_value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let key = interp.to_property_key(&key_value)?;
        match interp.get_own_property_descriptor_key(&target, &key)? {
            Some(desc) => Ok(interp.descriptor_to_object(&desc)),
            None => Ok(JsValue::Undefined),
        }
    });
    define(&obj, "getOwnPropertyDescriptor", get_desc_fn);

    let apply_fn = interp.make_native("apply", 3, |interp, _t, args, _n| {
        let target = first_arg(&args);
        if !interp.is_callable(&target) {
            return Err(type_error("Reflect.apply target is not a function"));
        }
        let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let list = args.get(2).cloned().unwrap_or(JsValue::Undefined);
        if !list.is_object() {
            return Err(type_error("Reflect.apply arguments list is not an object"));
        }
        let values = interp.argument_list(&list)?;
        interp.call_value(target, this_arg, values)
    });
    define(&obj, "apply", apply_fn);

    let construct_fn = interp.make_native("construct", 3, |interp, _t, args, _n| {
        let target = first_arg(&args);
        if !interp.is_constructor(&target) {
            return Err(type_error("Reflect.construct target is not a constructor"));
        }
        let list = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let values = if list.is_nullish() {
            Vec::new()
        } else {
            interp.argument_list(&list)?
        };
        // A third `newTarget` argument changes the instance
        // prototype; the common path delegates to construction.
        let new_target = args.get(2).cloned().unwrap_or(JsValue::Undefined);
        if matches!(new_target, JsValue::Undefined) {
            return interp.construct_value(target, values);
        }
        if !interp.is_constructor(&new_target) {
            return Err(type_error(
                "Reflect.construct newTarget is not a constructor",
            ));
        }
        let instance = interp.construct_value(target, values)?;
        let new_proto = interp.get_property(&new_target, "prototype")?;
        if new_proto.is_object() {
            if let Some(obj) = instance.as_object().cloned() {
                obj.set_prototype_value(Some(new_proto));
            }
        }
        Ok(instance)
    });
    define(&obj, "construct", construct_fn);

    interp.define_global("Reflect", JsValue::Object(obj));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reflect_get_set_has() {
        let result = crate::vortex_eval(
            "var o = { a: 1 }; Reflect.set(o, 'b', 2); \
             (Reflect.get(o, 'b') === 2) && Reflect.has(o, 'a') && (Reflect.ownKeys(o).length === 2)",
        )
        .expect("reflect basics");
        assert_eq!(result, JsValue::Bool(true));
    }

    #[test]
    fn test_reflect_apply() {
        let result =
            crate::vortex_eval("Reflect.apply(function (a, b) { return a + b; }, null, [19, 23])")
                .expect("reflect apply");
        assert_eq!(result, JsValue::Number(42.0));
    }
}
