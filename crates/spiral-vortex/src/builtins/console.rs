//! `console` builtin — `console.log`, `console.info`, `console.warn`,
//! `console.error`, `console.table`, `console.time`, `console.timeEnd`.

use crate::value::object::{JsObject, PropDesc};
use crate::value::JsValue;
use crate::vm::interpreter::Interpreter;

/// Format a list of JS values for console output (§2.1.1 — spec-like).
///
/// The format is intentionally simple: space-separated ToString of each
/// argument, with `%c`, `%d`, `%s`, `%o` substitution support deferred
/// to Phase 2.
pub fn format_args(args: &[JsValue]) -> String {
    args.iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Register the `console` object (`log`/`info`/`warn`/`error`
/// all append formatted arguments to the interpreter output).
pub(crate) fn install(interp: &mut Interpreter) {
    let obj = JsObject::with_prototype("Console", Some(interp.object_prototype_value()));
    for name in ["log", "info", "warn", "error"] {
        let method = interp.make_native(name, 0, |interp, _this, args, _is_new| {
            let mut texts: Vec<String> = Vec::new();
            for arg in &args {
                if matches!(arg, JsValue::String(_)) {
                    texts.push(arg.to_string());
                } else {
                    texts.push(interp.to_js_string(arg)?);
                }
            }
            let message = texts.join(" ");
            interp.console_out.push(message);
            Ok(JsValue::Undefined)
        });
        obj.define_descriptor(name, PropDesc::data_attrs(method, true, false, true));
    }
    interp.define_global("console", JsValue::Object(obj));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_args() {
        let args = vec![
            JsValue::String("hello".into()),
            JsValue::Number(42.0),
            JsValue::Bool(true),
        ];
        assert_eq!(format_args(&args), "hello 42 true");
    }

    #[test]
    fn test_format_empty() {
        assert_eq!(format_args(&[]), "");
    }
}
