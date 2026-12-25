//! Error constructors (`Error`, `TypeError`, …). Each constructor
//! creates an object whose prototype is the named error's
//! `.prototype`, itself chained to `Error.prototype`, so both
//! `new TypeError()` and a plain `TypeError()` call produce an
//! object that satisfies `instanceof TypeError` and
//! `instanceof Error`, and whose `constructor` resolves through
//! the prototype.

use crate::value::object::{JsObject, PropDesc};
use crate::value::JsValue;
use crate::vm::interpreter::{first_arg, Interpreter};

fn make_error_ctor(
    interp: &mut Interpreter,
    name: &'static str,
    class: &'static str,
    parent_prototype: JsValue,
) -> JsValue {
    let prototype_obj = JsObject::with_prototype(class, Some(parent_prototype));
    prototype_obj.define_descriptor(
        "name",
        PropDesc::data_attrs(JsValue::String(name.to_string()), true, false, true),
    );
    prototype_obj.define_descriptor(
        "message",
        PropDesc::data_attrs(JsValue::String(String::new()), true, false, true),
    );
    let prototype_value = JsValue::Object(prototype_obj.clone());
    let class_for_closure = class;
    let prototype_in_ctor = prototype_value.clone();
    let ctor = interp.make_native(name, 1, move |interp, _this, args, _is_new| {
        let message = match args.first() {
            None | Some(JsValue::Undefined) => String::new(),
            Some(value) => interp.to_js_string(value)?,
        };
        let obj = JsObject::with_prototype(class_for_closure, Some(prototype_in_ctor.clone()));
        obj.set_error_data();
        obj.define_descriptor(
            "message",
            PropDesc::data_attrs(JsValue::String(message), true, false, true),
        );
        Ok(JsValue::Object(obj))
    });
    if let Some(obj) = ctor.as_object().cloned() {
        obj.define_descriptor(
            "prototype",
            PropDesc::data_attrs(prototype_value.clone(), true, false, false),
        );
        prototype_obj.define_descriptor(
            "constructor",
            PropDesc::data_attrs(ctor.clone(), true, false, true),
        );
    }
    ctor
}

/// Register all error constructors.
pub(crate) fn install(interp: &mut Interpreter) {
    let object_prototype = interp.object_prototype_value();
    let error_ctor = make_error_ctor(interp, "Error", "Error", object_prototype);
    let error_prototype = error_ctor
        .as_object()
        .and_then(|obj| obj.get_own("prototype"))
        .unwrap_or_else(|| interp.object_prototype_value());

    for name in [
        "EvalError",
        "RangeError",
        "ReferenceError",
        "SyntaxError",
        "TypeError",
        "URIError",
    ] {
        let class: &'static str = match name {
            "EvalError" => "EvalError",
            "RangeError" => "RangeError",
            "ReferenceError" => "ReferenceError",
            "SyntaxError" => "SyntaxError",
            "TypeError" => "TypeError",
            _ => "URIError",
        };
        let ctor = make_error_ctor(interp, name, class, error_prototype.clone());
        interp.define_global(name, ctor);
    }
    interp.define_global("Error", error_ctor);

    // AggregateError carries an `errors` array.
    let aggregate_prototype_obj =
        JsObject::with_prototype("AggregateError", Some(error_prototype.clone()));
    aggregate_prototype_obj.define_descriptor(
        "name",
        PropDesc::data_attrs(
            JsValue::String("AggregateError".to_string()),
            true,
            false,
            true,
        ),
    );
    let aggregate_prototype = JsValue::Object(aggregate_prototype_obj.clone());
    let aggregate_ctor = interp.make_native("AggregateError", 1, |interp, _this, args, _is_new| {
        let errors_value = interp.iterable_values(&first_arg(&args))?;
        let errors = interp.create_array(errors_value);
        let message = match args.get(1) {
            None | Some(JsValue::Undefined) => String::new(),
            Some(value) => interp.to_js_string(value)?,
        };
        let obj = JsObject::with_prototype(
            "AggregateError",
            Some(interp.ctor_prototype("AggregateError")),
        );
        obj.set_error_data();
        obj.define_descriptor(
            "message",
            PropDesc::data_attrs(JsValue::String(message), true, false, true),
        );
        obj.define_descriptor("errors", PropDesc::data_attrs(errors, true, false, true));
        Ok(JsValue::Object(obj))
    });
    if let Some(obj) = aggregate_ctor.as_object().cloned() {
        obj.define_descriptor(
            "prototype",
            PropDesc::data_attrs(aggregate_prototype, true, false, false),
        );
    }
    interp.define_global("AggregateError", aggregate_ctor);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_error_subclass_chain() {
        let result = crate::vortex_eval(
            "var e = new TypeError('bad'); (e instanceof TypeError) && (e instanceof Error) && e.message",
        )
        .expect("error chain");
        assert_eq!(result, JsValue::String("bad".to_string()));
    }

    #[test]
    fn test_plain_call_creates_error() {
        let result = crate::vortex_eval("Error('x').message").expect("plain Error call");
        assert_eq!(result, JsValue::String("x".to_string()));
    }
}
