//! `Proxy` builtin. The Proxy object itself is an ordinary
//! shared object carrying target/handler internal slots; every
//! operation on it (property access, `in`, `delete`, `new`,
//! calling, prototype queries) is dispatched through the
//! interpreter's Proxy-aware property machinery, which consults
//! the handler traps and otherwise forwards to the target.

use crate::error::VortexError;
use crate::value::JsValue;
use crate::vm::interpreter::{first_arg, FlowError, Interpreter};

fn type_error(message: impl Into<String>) -> FlowError {
    FlowError::Engine(VortexError::TypeError(message.into()))
}

/// Register the `Proxy` constructor.
pub(crate) fn install(interp: &mut Interpreter) {
    let proxy_ctor = interp.make_native("Proxy", 2, |interp, _this, args, is_new| {
        if !is_new {
            return Err(type_error("Proxy constructor requires new"));
        }
        let target = first_arg(&args);
        let handler = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        if !target.is_object() {
            return Err(type_error(
                "Cannot create proxy with a non-object as target",
            ));
        }
        if !handler.is_object() {
            return Err(type_error(
                "Cannot create proxy with a non-object as handler",
            ));
        }
        let target_callable = interp.is_callable(&target);
        let class: &'static str = target.as_object().map(|o| o.class()).unwrap_or("Object");
        let target_prototype = target.as_object().and_then(|obj| obj.prototype_value());
        let proxy_obj = crate::value::object::JsObject::with_prototype(class, target_prototype);
        proxy_obj.set_proxy(crate::value::object::ProxySlot {
            target: target.clone(),
            handler,
        });
        if target_callable {
            Ok(JsValue::Function(proxy_obj))
        } else {
            Ok(JsValue::Object(proxy_obj))
        }
    });
    interp.define_global("Proxy", proxy_ctor);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_proxy_get_trap() {
        let result = crate::vortex_eval(
            "var p = new Proxy({ a: 41 }, { get: function (t, k) { return t[k] + 1; } }); p.a",
        )
        .expect("proxy get");
        assert_eq!(result, JsValue::Number(42.0));
    }

    #[test]
    fn test_proxy_requires_new() {
        let result = crate::vortex_eval("Proxy({}, {})");
        assert!(matches!(result, Err(VortexError::TypeError(_))));
    }
}
