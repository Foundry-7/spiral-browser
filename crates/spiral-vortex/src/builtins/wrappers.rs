//! `String`, `Number` and `Boolean` constructors, their
//! prototypes, and the global `parseInt`/`parseFloat` algorithms.

use crate::error::VortexError;
use crate::value::object::{JsObject, PropDesc};
use crate::value::JsValue;
use crate::vm::interpreter::{first_arg, FlowError, Interpreter};
use std::cell::RefCell;
use std::rc::Rc;

fn type_error(message: impl Into<String>) -> FlowError {
    FlowError::Engine(VortexError::TypeError(message.into()))
}

fn define_method(obj: &JsObject, name: &str, value: JsValue) {
    obj.define_descriptor(name, PropDesc::data_attrs(value, true, false, true));
}

/// The primitive string behind a string primitive or a boxed
/// String object; TypeError otherwise.
fn this_string(interp: &mut Interpreter, this: &JsValue, what: &str) -> Result<String, FlowError> {
    match this {
        JsValue::String(s) => Ok(s.clone()),
        JsValue::Object(obj) | JsValue::Function(obj) => match obj.primitive_value() {
            Some(JsValue::String(s)) => Ok(s),
            Some(other) => interp.to_js_string(&other),
            None => Err(type_error(format!(
                "{what} called on incompatible receiver"
            ))),
        },
        _ => Err(type_error(format!(
            "{what} called on incompatible receiver"
        ))),
    }
}

/// RequireObjectCoercible + ToString for most
/// `String.prototype` methods: any non-nullish `this` converts
/// (objects through `@@toPrimitive`/`toString`), unlike
/// `String.prototype.toString`/`valueOf`, which stay strict
/// via [`this_string`].
fn this_to_string(
    interp: &mut Interpreter,
    this: &JsValue,
    what: &str,
) -> Result<String, FlowError> {
    if matches!(this, JsValue::Undefined | JsValue::Null) {
        return Err(type_error(format!("{what} called on null or undefined")));
    }
    interp.to_js_string(this)
}

/// The ECMAScript WhiteSpace + LineTerminator set (trim
/// operations): TAB/VT/FF/SP/NBSP/ZWNBSP, the Unicode space
/// separators, and the line terminators LF/CR/LS/PS.
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

fn this_number(interp: &mut Interpreter, this: &JsValue, what: &str) -> Result<f64, FlowError> {
    match this {
        JsValue::Number(n) => Ok(*n),
        JsValue::Object(obj) | JsValue::Function(obj) => match obj.primitive_value() {
            Some(JsValue::Number(n)) => Ok(n),
            Some(other) => interp.to_number_value(&other),
            None => Err(type_error(format!(
                "{what} called on incompatible receiver"
            ))),
        },
        _ => Err(type_error(format!(
            "{what} called on incompatible receiver"
        ))),
    }
}

fn utf16_units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn string_from_units(units: &[u16]) -> String {
    char::decode_utf16(units.iter().copied())
        .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

fn to_integer(interp: &mut Interpreter, value: &JsValue) -> Result<f64, FlowError> {
    let number = interp.to_number_value(value)?;
    if number.is_nan() {
        return Ok(0.0);
    }
    if number.is_infinite() {
        return Ok(number);
    }
    Ok(number.trunc())
}

fn install_string(interp: &mut Interpreter) {
    let prototype_obj = JsObject::with_prototype("String", Some(interp.object_prototype_value()));
    prototype_obj.set_primitive_value(JsValue::String(String::new()));
    let prototype = JsValue::Object(prototype_obj.clone());

    let ctor = interp.make_native("String", 1, |interp, _this, args, is_new| {
        let arg = first_arg(&args);
        // `new String(sym)` throws: the constructor path does
        // not take the plain-call Symbol rendering below.
        if is_new && matches!(arg, JsValue::Symbol(_)) {
            return Err(type_error("Cannot convert a Symbol value to a string"));
        }
        // `String(sym)` is the one implicit conversion that
        // renders a Symbol instead of throwing (§20.1.1.1).
        let text = match &arg {
            JsValue::Symbol(data) => data.to_display_string(),
            other => interp.to_js_string(other)?,
        };
        if is_new {
            let obj = JsObject::with_prototype("String", Some(interp.ctor_prototype("String")));
            obj.set_primitive_value(JsValue::String(text));
            Ok(JsValue::Object(obj))
        } else {
            Ok(JsValue::String(text))
        }
    });
    if let Some(obj) = ctor.as_object().cloned() {
        obj.define_descriptor(
            "prototype",
            PropDesc::data_attrs(prototype.clone(), true, false, false),
        );
        prototype_obj.define_descriptor(
            "constructor",
            PropDesc::data_attrs(ctor.clone(), true, false, true),
        );
    }
    interp.define_global("String", ctor.clone());
    let Some(ctor_obj) = ctor.as_object().cloned() else {
        return;
    };

    let from_char_code = interp.make_native("fromCharCode", 1, |_interp, _this, args, _is_new| {
        let mut out = String::new();
        for arg in &args {
            let number = arg.to_number();
            let unit = if number.is_finite() {
                (number.trunc() as i64).rem_euclid(65536) as u16
            } else {
                0
            };
            out.push_str(&crate::value::string::from_char_code(unit));
        }
        Ok(JsValue::String(out))
    });
    define_method(&ctor_obj, "fromCharCode", from_char_code);

    let to_string = interp.make_native("toString", 0, |interp, this, _a, _n| {
        Ok(JsValue::String(this_string(
            interp,
            &this,
            "String.prototype.toString",
        )?))
    });
    define_method(&prototype_obj, "toString", to_string);
    let value_of = interp.make_native("valueOf", 0, |interp, this, _a, _n| {
        Ok(JsValue::String(this_string(
            interp,
            &this,
            "String.prototype.valueOf",
        )?))
    });
    define_method(&prototype_obj, "valueOf", value_of);

    let char_at = interp.make_native("charAt", 1, |interp, this, args, _n| {
        let text = this_to_string(interp, &this, "String.prototype.charAt")?;
        let index = to_integer(interp, &first_arg(&args))?;
        if index < 0.0 {
            return Ok(JsValue::String(String::new()));
        }
        let units = utf16_units(&text);
        match units.get(index as usize) {
            Some(unit) => Ok(JsValue::String(string_from_units(&[*unit]))),
            None => Ok(JsValue::String(String::new())),
        }
    });
    define_method(&prototype_obj, "charAt", char_at);

    let char_code_at = interp.make_native("charCodeAt", 1, |interp, this, args, _n| {
        let text = this_to_string(interp, &this, "String.prototype.charCodeAt")?;
        let index = to_integer(interp, &first_arg(&args))?;
        if index < 0.0 {
            return Ok(JsValue::Number(f64::NAN));
        }
        match crate::value::string::char_code_at(&text, index as usize) {
            Some(unit) => Ok(JsValue::Number(unit as f64)),
            None => Ok(JsValue::Number(f64::NAN)),
        }
    });
    define_method(&prototype_obj, "charCodeAt", char_code_at);

    let includes = interp.make_native("includes", 1, |interp, this, args, _n| {
        let text = this_to_string(interp, &this, "String.prototype.includes")?;
        let needle_value = first_arg(&args);
        let needle = interp.to_js_string(&needle_value)?;
        Ok(JsValue::Bool(text.contains(&needle)))
    });
    define_method(&prototype_obj, "includes", includes);

    let index_of = interp.make_native("indexOf", 1, |interp, this, args, _n| {
        let text = this_to_string(interp, &this, "String.prototype.indexOf")?;
        let needle_value = first_arg(&args);
        let needle = interp.to_js_string(&needle_value)?;
        let units = utf16_units(&text);
        let needle_units = utf16_units(&needle);
        if needle_units.is_empty() {
            return Ok(JsValue::Number(0.0));
        }
        for start in 0..=units.len().saturating_sub(needle_units.len()) {
            if units[start..start + needle_units.len()] == needle_units[..] {
                return Ok(JsValue::Number(start as f64));
            }
        }
        Ok(JsValue::Number(-1.0))
    });
    define_method(&prototype_obj, "indexOf", index_of);

    let slice = interp.make_native("slice", 2, |interp, this, args, _n| {
        let text = this_to_string(interp, &this, "String.prototype.slice")?;
        let units = utf16_units(&text);
        let len = units.len() as f64;
        let relative = |number: f64| -> usize {
            if number.is_nan() {
                0
            } else if number < 0.0 {
                let from_end = len + number.trunc();
                if from_end < 0.0 {
                    0
                } else {
                    from_end as usize
                }
            } else {
                (number.trunc().min(len)) as usize
            }
        };
        let start = relative(to_integer(interp, &first_arg(&args))?);
        let end = match args.get(1) {
            None | Some(JsValue::Undefined) => units.len(),
            Some(value) => relative(to_integer(interp, value)?),
        };
        if start >= end {
            return Ok(JsValue::String(String::new()));
        }
        Ok(JsValue::String(string_from_units(&units[start..end])))
    });
    define_method(&prototype_obj, "slice", slice);

    let substring = interp.make_native("substring", 2, |interp, this, args, _n| {
        let text = this_to_string(interp, &this, "String.prototype.substring")?;
        let units = utf16_units(&text);
        let len = units.len() as f64;
        let clamp = |number: f64| -> usize {
            if number.is_nan() || number < 0.0 {
                0
            } else {
                (number.trunc().min(len)) as usize
            }
        };
        let mut start = clamp(to_integer(interp, &first_arg(&args))?);
        let mut end = match args.get(1) {
            None | Some(JsValue::Undefined) => units.len(),
            Some(value) => clamp(to_integer(interp, value)?),
        };
        if start > end {
            std::mem::swap(&mut start, &mut end);
        }
        Ok(JsValue::String(string_from_units(&units[start..end])))
    });
    define_method(&prototype_obj, "substring", substring);

    let concat = interp.make_native("concat", 1, |interp, this, args, _n| {
        let mut out = this_to_string(interp, &this, "String.prototype.concat")?;
        for arg in &args {
            out.push_str(&interp.to_js_string(arg)?);
        }
        Ok(JsValue::String(out))
    });
    define_method(&prototype_obj, "concat", concat);

    let repeat = interp.make_native("repeat", 1, |interp, this, args, _n| {
        let text = this_to_string(interp, &this, "String.prototype.repeat")?;
        let count = to_integer(interp, &first_arg(&args))?;
        if count < 0.0 {
            return Err(FlowError::Engine(VortexError::RangeError(
                "Invalid count value".to_string(),
            )));
        }
        if count > 1_000_000.0 {
            return Err(FlowError::Engine(VortexError::RangeError(
                "Invalid string length".to_string(),
            )));
        }
        Ok(JsValue::String(text.repeat(count as usize)))
    });
    define_method(&prototype_obj, "repeat", repeat);

    let trim = interp.make_native("trim", 0, |interp, this, _a, _n| {
        let text = this_to_string(interp, &this, "String.prototype.trim")?;
        Ok(JsValue::String(
            text.trim_matches(is_js_whitespace).to_string(),
        ))
    });
    define_method(&prototype_obj, "trim", trim);

    let trim_start = interp.make_native("trimStart", 0, |interp, this, _a, _n| {
        let text = this_to_string(interp, &this, "String.prototype.trimStart")?;
        Ok(JsValue::String(
            text.trim_start_matches(is_js_whitespace).to_string(),
        ))
    });
    define_method(&prototype_obj, "trimStart", trim_start);

    let trim_end = interp.make_native("trimEnd", 0, |interp, this, _a, _n| {
        let text = this_to_string(interp, &this, "String.prototype.trimEnd")?;
        Ok(JsValue::String(
            text.trim_end_matches(is_js_whitespace).to_string(),
        ))
    });
    define_method(&prototype_obj, "trimEnd", trim_end);

    let to_lower = interp.make_native("toLowerCase", 0, |interp, this, _a, _n| {
        let text = this_to_string(interp, &this, "String.prototype.toLowerCase")?;
        Ok(JsValue::String(text.to_lowercase()))
    });
    define_method(&prototype_obj, "toLowerCase", to_lower);

    let to_upper = interp.make_native("toUpperCase", 0, |interp, this, _a, _n| {
        let text = this_to_string(interp, &this, "String.prototype.toUpperCase")?;
        Ok(JsValue::String(text.to_uppercase()))
    });
    define_method(&prototype_obj, "toUpperCase", to_upper);

    let starts_with = interp.make_native("startsWith", 1, |interp, this, args, _n| {
        let text = this_to_string(interp, &this, "String.prototype.startsWith")?;
        let needle = interp.to_js_string(&first_arg(&args))?;
        Ok(JsValue::Bool(text.starts_with(&needle)))
    });
    define_method(&prototype_obj, "startsWith", starts_with);

    let ends_with = interp.make_native("endsWith", 1, |interp, this, args, _n| {
        let text = this_to_string(interp, &this, "String.prototype.endsWith")?;
        let needle = interp.to_js_string(&first_arg(&args))?;
        Ok(JsValue::Bool(text.ends_with(&needle)))
    });
    define_method(&prototype_obj, "endsWith", ends_with);

    let split = interp.make_native("split", 2, |interp, this, args, _n| {
        let text = this_to_string(interp, &this, "String.prototype.split")?;
        let separator_value = first_arg(&args);
        if matches!(separator_value, JsValue::Undefined) {
            return Ok(interp.create_array(vec![JsValue::String(text)]));
        }
        let separator = interp.to_js_string(&separator_value)?;
        let limit = match args.get(1) {
            None | Some(JsValue::Undefined) => usize::MAX,
            Some(value) => {
                let n = interp.to_number_value(value)?;
                if n.is_nan() || n < 0.0 {
                    0
                } else {
                    n.trunc() as usize
                }
            }
        };
        if limit == 0 {
            return Ok(interp.create_array(Vec::new()));
        }
        let mut parts: Vec<JsValue> = Vec::new();
        if separator.is_empty() {
            for ch in text.chars() {
                if parts.len() >= limit {
                    break;
                }
                parts.push(JsValue::String(ch.to_string()));
            }
        } else {
            for part in text.split(&separator) {
                if parts.len() >= limit {
                    break;
                }
                parts.push(JsValue::String(part.to_string()));
            }
        }
        Ok(interp.create_array(parts))
    });
    define_method(&prototype_obj, "split", split);

    let replace = interp.make_native("replace", 2, |interp, this, args, _n| {
        let text = this_to_string(interp, &this, "String.prototype.replace")?;
        let search = interp.to_js_string(&first_arg(&args))?;
        let replacement_value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        if interp.is_callable(&replacement_value) {
            // Function replacer: called once per match of a
            // plain string search (first match only, per spec
            // for string patterns).
            let position = text.find(&search);
            let replacement = match position {
                Some(pos) => {
                    let matched = JsValue::String(search.clone());
                    let result = interp.call_value(
                        replacement_value,
                        JsValue::Undefined,
                        vec![
                            matched,
                            JsValue::Number(pos as f64),
                            JsValue::String(text.clone()),
                        ],
                    )?;
                    interp.to_js_string(&result)?
                }
                None => return Ok(JsValue::String(text)),
            };
            let pos = position.expect("position checked");
            let mut out = String::with_capacity(text.len());
            out.push_str(&text[..pos]);
            out.push_str(&replacement);
            out.push_str(&text[pos + search.len()..]);
            return Ok(JsValue::String(out));
        }
        let replacement = interp.to_js_string(&replacement_value)?;
        let pos = text.find(&search);
        let expanded = match pos {
            Some(p) => {
                expand_replacement(&replacement, &search, &text[..p], &text[p + search.len()..])
            }
            None => expand_replacement(&replacement, &search, &text, ""),
        };
        Ok(JsValue::String(text.replacen(&search, &expanded, 1)))
    });
    define_method(&prototype_obj, "replace", replace);

    let replace_all = interp.make_native("replaceAll", 2, |interp, this, args, _n| {
        let text = this_to_string(interp, &this, "String.prototype.replaceAll")?;
        let search = interp.to_js_string(&first_arg(&args))?;
        let replacement_value = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        if interp.is_callable(&replacement_value) {
            let mut out = String::new();
            let mut rest = text.as_str();
            loop {
                match rest.find(&search) {
                    Some(pos) => {
                        out.push_str(&rest[..pos]);
                        let global_pos = text.len() - rest.len() + pos;
                        let result = interp.call_value(
                            replacement_value.clone(),
                            JsValue::Undefined,
                            vec![
                                JsValue::String(search.clone()),
                                JsValue::Number(global_pos as f64),
                                JsValue::String(text.clone()),
                            ],
                        )?;
                        out.push_str(&interp.to_js_string(&result)?);
                        let advance = if search.is_empty() {
                            pos + 1
                        } else {
                            pos + search.len()
                        };
                        if advance >= rest.len() {
                            if search.is_empty() && pos < rest.len() {
                                out.push_str(&rest[pos..]);
                            }
                            break;
                        }
                        rest = &rest[advance..];
                    }
                    None => {
                        out.push_str(rest);
                        break;
                    }
                }
            }
            return Ok(JsValue::String(out));
        }
        let replacement = interp.to_js_string(&replacement_value)?;
        let mut out = String::new();
        let mut rest = text.as_str();
        loop {
            match rest.find(&search) {
                Some(pos) => {
                    out.push_str(&rest[..pos]);
                    let global_pos = text.len() - rest.len() + pos;
                    out.push_str(&expand_replacement(
                        &replacement,
                        &search,
                        &text[..global_pos],
                        &text[global_pos + search.len()..],
                    ));
                    if search.is_empty() {
                        if pos < rest.len() {
                            let ch_len = rest[pos..]
                                .chars()
                                .next()
                                .map(|c| c.len_utf8())
                                .unwrap_or(0);
                            out.push_str(&rest[pos..pos + ch_len]);
                            if pos + ch_len >= rest.len() {
                                break;
                            }
                            rest = &rest[pos + ch_len..];
                        } else {
                            break;
                        }
                    } else {
                        rest = &rest[pos + search.len()..];
                        if rest.is_empty() {
                            break;
                        }
                    }
                }
                None => {
                    out.push_str(rest);
                    break;
                }
            }
        }
        Ok(JsValue::String(out))
    });
    define_method(&prototype_obj, "replaceAll", replace_all);

    // `String.prototype[Symbol.iterator]`: iterate Unicode
    // code points (the engine's `for...of` over strings uses
    // the same unit).
    if let Some(iterator_key) = interp.well_known_key("iterator") {
        let string_iterator = interp.make_native("[Symbol.iterator]", 0, |interp, this, _a, _n| {
            let text = this_to_string(interp, &this, "String.prototype[Symbol.iterator]")?;
            let values: Vec<JsValue> = text
                .chars()
                .map(|c| JsValue::String(c.to_string()))
                .collect();
            let state = Rc::new(RefCell::new(0usize));
            let values_rc = Rc::new(values);
            let iter_obj =
                interp.create_object("String Iterator", Some(interp.object_prototype_value()));
            let next_state = state.clone();
            let next_values = values_rc.clone();
            let next = interp.make_native("next", 0, move |_interp, _this, _a, _n| {
                let mut index = next_state.borrow_mut();
                let (value, done) = match next_values.get(*index) {
                    Some(value) => {
                        *index += 1;
                        (value.clone(), false)
                    }
                    None => (JsValue::Undefined, true),
                };
                let result = JsValue::Object(JsObject::new("Object"));
                if let Some(result_obj) = result.as_object() {
                    result_obj.set("value", value);
                    result_obj.set("done", JsValue::Bool(done));
                }
                Ok(result)
            });
            if let Some(obj) = iter_obj.as_object() {
                obj.define_descriptor("next", PropDesc::data_attrs(next, true, false, true));
            }
            Ok(iter_obj)
        });
        prototype_obj.define_descriptor_key(
            &iterator_key,
            PropDesc::data_attrs(string_iterator, true, false, true),
        );
    }
}

fn expand_replacement(template: &str, matched: &str, prefix: &str, suffix: &str) -> String {
    let mut out = String::new();
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '$' {
            match chars.next() {
                Some('$') => out.push('$'),
                Some('&') => out.push_str(matched),
                Some('`') => out.push_str(prefix),
                Some('\'') => out.push_str(suffix),
                Some(other) => {
                    out.push('$');
                    out.push(other);
                }
                None => out.push('$'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn install_number(interp: &mut Interpreter) {
    let prototype_obj = JsObject::with_prototype("Number", Some(interp.object_prototype_value()));
    // %Number.prototype% is itself a Number wrapper over +0.
    prototype_obj.set_primitive_value(JsValue::Number(0.0));
    let prototype = JsValue::Object(prototype_obj.clone());

    let ctor = interp.make_native("Number", 1, |interp, _this, args, is_new| {
        let arg = first_arg(&args);
        let number = if matches!(arg, JsValue::Undefined) && args.is_empty() {
            0.0
        } else {
            interp.to_number_value(&arg)?
        };
        if is_new {
            let obj = JsObject::with_prototype("Number", Some(interp.ctor_prototype("Number")));
            obj.set_primitive_value(JsValue::Number(number));
            Ok(JsValue::Object(obj))
        } else {
            Ok(JsValue::Number(number))
        }
    });
    if let Some(obj) = ctor.as_object().cloned() {
        obj.define_descriptor(
            "prototype",
            PropDesc::data_attrs(prototype.clone(), true, false, false),
        );
        prototype_obj.define_descriptor(
            "constructor",
            PropDesc::data_attrs(ctor.clone(), true, false, true),
        );
        let constants: [(&str, f64); 5] = [
            ("EPSILON", f64::EPSILON),
            ("MAX_SAFE_INTEGER", 9_007_199_254_740_991.0),
            ("MIN_SAFE_INTEGER", -9_007_199_254_740_991.0),
            ("MAX_VALUE", f64::MAX),
            ("MIN_VALUE", f64::MIN_POSITIVE),
        ];
        for (name, value) in constants {
            obj.define_descriptor(
                name,
                PropDesc::data_attrs(JsValue::Number(value), false, false, false),
            );
        }
        obj.define_descriptor(
            "NEGATIVE_INFINITY",
            PropDesc::data_attrs(JsValue::Number(f64::NEG_INFINITY), false, false, false),
        );
        obj.define_descriptor(
            "POSITIVE_INFINITY",
            PropDesc::data_attrs(JsValue::Number(f64::INFINITY), false, false, false),
        );
        obj.define_descriptor(
            "NaN",
            PropDesc::data_attrs(JsValue::Number(f64::NAN), false, false, false),
        );
    }
    interp.define_global("Number", ctor.clone());
    let Some(ctor_obj) = ctor.as_object().cloned() else {
        return;
    };

    let is_nan_fn = interp.make_native("isNaN", 1, |_interp, _this, args, _n| {
        Ok(JsValue::Bool(
            matches!(first_arg(&args), JsValue::Number(n) if n.is_nan()),
        ))
    });
    define_method(&ctor_obj, "isNaN", is_nan_fn);
    let is_finite_fn = interp.make_native("isFinite", 1, |_interp, _this, args, _n| {
        Ok(JsValue::Bool(match first_arg(&args) {
            JsValue::Number(n) => n.is_finite(),
            _ => false,
        }))
    });
    define_method(&ctor_obj, "isFinite", is_finite_fn);
    let is_integer_fn = interp.make_native("isInteger", 1, |_interp, _this, args, _n| {
        Ok(JsValue::Bool(match first_arg(&args) {
            JsValue::Number(n) => crate::value::number::is_integer(n),
            _ => false,
        }))
    });
    define_method(&ctor_obj, "isInteger", is_integer_fn);
    let is_safe_fn = interp.make_native("isSafeInteger", 1, |_interp, _this, args, _n| {
        Ok(JsValue::Bool(match first_arg(&args) {
            JsValue::Number(n) => crate::value::number::is_safe_integer(n),
            _ => false,
        }))
    });
    define_method(&ctor_obj, "isSafeInteger", is_safe_fn);
    let parse_int_fn = interp.make_native("parseInt", 2, |interp, _this, args, _n| {
        parse_int_value(interp, &args)
    });
    define_method(&ctor_obj, "parseInt", parse_int_fn);
    let parse_float_fn = interp.make_native("parseFloat", 1, |interp, _this, args, _n| {
        parse_float_value(interp, &args)
    });
    define_method(&ctor_obj, "parseFloat", parse_float_fn);

    let to_string = interp.make_native("toString", 1, |interp, this, args, _n| {
        let number = this_number(interp, &this, "Number.prototype.toString")?;
        let radix_value = args.first().cloned().unwrap_or(JsValue::Undefined);
        let radix = if matches!(radix_value, JsValue::Undefined) {
            10
        } else {
            let r = interp.to_number_value(&radix_value)?;
            if r > 1.0 && r <= 36.0 && r.trunc() == r {
                r as u32
            } else {
                return Err(FlowError::Engine(VortexError::RangeError(
                    "radix must be between 2 and 36".to_string(),
                )));
            }
        };
        Ok(JsValue::String(format_number_radix(number, radix)))
    });
    define_method(&prototype_obj, "toString", to_string);
    let value_of = interp.make_native("valueOf", 0, |interp, this, _a, _n| {
        Ok(JsValue::Number(this_number(
            interp,
            &this,
            "Number.prototype.valueOf",
        )?))
    });
    define_method(&prototype_obj, "valueOf", value_of);
}

fn format_number_radix(number: f64, radix: u32) -> String {
    if radix == 10 {
        return crate::value::number::format_number(number);
    }
    // Integer radix conversion for values within the safe
    // integer range; other magnitudes fall back to decimal
    // formatting (fractional radix conversion is out of scope).
    if !number.is_finite() || number.is_nan() {
        return crate::value::number::format_number(number);
    }
    if number == number.trunc() && number.abs() <= 9_007_199_254_740_991.0 {
        let negative = number.is_sign_negative() && number != 0.0;
        let mut magnitude = number.abs() as u64;
        if magnitude == 0 {
            return "0".to_string();
        }
        let mut digits = Vec::new();
        while magnitude > 0 {
            let digit = (magnitude % radix as u64) as u32;
            let ch = char::from_digit(digit, 36)
                .map(|c| c.to_ascii_lowercase())
                .unwrap_or('0');
            digits.push(ch);
            magnitude /= radix as u64;
        }
        if negative {
            digits.push('-');
        }
        return digits.iter().rev().collect();
    }
    crate::value::number::format_number(number)
}

fn install_boolean(interp: &mut Interpreter) {
    let prototype_obj = JsObject::with_prototype("Boolean", Some(interp.object_prototype_value()));
    // %Boolean.prototype% is itself a Boolean wrapper over false.
    prototype_obj.set_primitive_value(JsValue::Bool(false));
    let prototype = JsValue::Object(prototype_obj.clone());

    let ctor = interp.make_native("Boolean", 1, |interp, _this, args, is_new| {
        let value = first_arg(&args).to_boolean();
        if is_new {
            let obj = JsObject::with_prototype("Boolean", Some(interp.ctor_prototype("Boolean")));
            obj.set_primitive_value(JsValue::Bool(value));
            Ok(JsValue::Object(obj))
        } else {
            Ok(JsValue::Bool(value))
        }
    });
    if let Some(obj) = ctor.as_object().cloned() {
        obj.define_descriptor(
            "prototype",
            PropDesc::data_attrs(prototype.clone(), true, false, false),
        );
        prototype_obj.define_descriptor(
            "constructor",
            PropDesc::data_attrs(ctor.clone(), true, false, true),
        );
    }
    interp.define_global("Boolean", ctor);

    let to_string = interp.make_native("toString", 0, |_interp, this, _a, _n| {
        let value = match &this {
            JsValue::Bool(b) => *b,
            JsValue::Object(obj) | JsValue::Function(obj) => match obj.primitive_value() {
                Some(JsValue::Bool(b)) => b,
                _ => {
                    return Err(type_error(
                        "Boolean.prototype.toString called on incompatible receiver",
                    ))
                }
            },
            _ => {
                return Err(type_error(
                    "Boolean.prototype.toString called on incompatible receiver",
                ))
            }
        };
        Ok(JsValue::String(value.to_string()))
    });
    define_method(&prototype_obj, "toString", to_string);
    let value_of = interp.make_native("valueOf", 0, |_interp, this, _a, _n| match &this {
        JsValue::Bool(b) => Ok(JsValue::Bool(*b)),
        JsValue::Object(obj) | JsValue::Function(obj) => match obj.primitive_value() {
            Some(JsValue::Bool(b)) => Ok(JsValue::Bool(b)),
            _ => Err(type_error(
                "Boolean.prototype.valueOf called on incompatible receiver",
            )),
        },
        _ => Err(type_error(
            "Boolean.prototype.valueOf called on incompatible receiver",
        )),
    });
    define_method(&prototype_obj, "valueOf", value_of);
}

/// Register `String`, `Number` and `Boolean`.
pub(crate) fn install(interp: &mut Interpreter) {
    install_string(interp);
    install_number(interp);
    install_boolean(interp);
}

/// The `parseInt` algorithm (string, radix).
pub(crate) fn parse_int_value(
    interp: &mut Interpreter,
    args: &[JsValue],
) -> Result<JsValue, FlowError> {
    let text_value = first_arg(args);
    let text = interp.to_js_string(&text_value)?;
    let radix_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
    let mut radix_number = if matches!(radix_arg, JsValue::Undefined) {
        0.0
    } else {
        interp.to_number_value(&radix_arg)?
    };
    if radix_number.is_nan() {
        radix_number = 0.0;
    }
    let mut radix = radix_number.trunc() as i64;
    let trimmed = text.trim_start();
    let (sign, digits_part) = if let Some(rest) = trimmed.strip_prefix('-') {
        (-1.0, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (1.0, rest)
    } else {
        (1.0, trimmed)
    };
    let mut digits_text = digits_part;
    if radix == 0 {
        if digits_text.starts_with("0x") || digits_text.starts_with("0X") {
            radix = 16;
            digits_text = &digits_text[2..];
        } else {
            radix = 10;
        }
    } else if !(2..=36).contains(&radix) {
        return Ok(JsValue::Number(f64::NAN));
    } else if radix == 16 && (digits_text.starts_with("0x") || digits_text.starts_with("0X")) {
        digits_text = &digits_text[2..];
    }
    let radix_u32 = radix as u32;
    let mut value: f64 = 0.0;
    let mut seen_digit = false;
    for ch in digits_text.chars() {
        let Some(digit) = ch.to_digit(radix_u32) else {
            break;
        };
        seen_digit = true;
        value = value * radix as f64 + digit as f64;
    }
    if !seen_digit {
        return Ok(JsValue::Number(f64::NAN));
    }
    Ok(JsValue::Number(sign * value))
}

/// The `parseFloat` algorithm: the longest valid numeric prefix.
pub(crate) fn parse_float_value(
    interp: &mut Interpreter,
    args: &[JsValue],
) -> Result<JsValue, FlowError> {
    let text_value = first_arg(args);
    let text = interp.to_js_string(&text_value)?;
    let trimmed = text.trim_start();
    let bytes: Vec<char> = trimmed.chars().collect();
    let mut index = 0usize;
    if index < bytes.len() && (bytes[index] == '+' || bytes[index] == '-') {
        index += 1;
    }
    let rest: String = bytes[index..].iter().collect();
    if rest.starts_with("Infinity") {
        let sign = if trimmed.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
        return Ok(JsValue::Number(sign));
    }
    let mut seen_digit = false;
    let mut seen_dot = false;
    while index < bytes.len() {
        let ch = bytes[index];
        if ch.is_ascii_digit() {
            seen_digit = true;
            index += 1;
        } else if ch == '.' && !seen_dot {
            seen_dot = true;
            index += 1;
        } else {
            break;
        }
    }
    if index < bytes.len() && (bytes[index] == 'e' || bytes[index] == 'E') {
        let mut exp_index = index + 1;
        if exp_index < bytes.len() && (bytes[exp_index] == '+' || bytes[exp_index] == '-') {
            exp_index += 1;
        }
        let mut exp_digits = 0usize;
        while exp_index < bytes.len() && bytes[exp_index].is_ascii_digit() {
            exp_digits += 1;
            exp_index += 1;
        }
        if exp_digits > 0 {
            index = exp_index;
        }
    }
    if !seen_digit {
        return Ok(JsValue::Number(f64::NAN));
    }
    let end = trimmed
        .char_indices()
        .nth(index)
        .map(|(i, _)| i)
        .unwrap_or(trimmed.len());
    let prefix = &trimmed[..end];
    match prefix.parse::<f64>() {
        Ok(n) => Ok(JsValue::Number(n)),
        Err(_) => Ok(JsValue::Number(f64::NAN)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_int_float() {
        let eval_num = |src: &str| match crate::vortex_eval(src) {
            Ok(JsValue::Number(n)) => n,
            other => panic!("expected number from {src}: {other:?}"),
        };
        assert_eq!(eval_num("parseInt('42px')"), 42.0);
        assert_eq!(eval_num("parseInt('0x1f')"), 31.0);
        assert_eq!(eval_num("parseInt('11', 2)"), 3.0);
        assert!(eval_num("parseInt('zz')").is_nan());
        assert_eq!(eval_num("parseFloat('3.5e2x')"), 350.0);
        assert_eq!(eval_num("Number(' 12 ')"), 12.0);
        assert_eq!(eval_num("String(42).length"), 2.0);
    }

    #[test]
    fn test_string_methods() {
        let result = crate::vortex_eval("'hello'.charAt(1) + ':' + 'a,b'.split(',').length")
            .expect("string methods");
        assert_eq!(result, JsValue::String("e:2".to_string()));
    }

    #[test]
    fn test_new_string_symbol_throws() {
        // Plain `String(sym)` renders the symbol…
        let result = crate::vortex_eval("String(Symbol('x'))").expect("String(Symbol)");
        assert_eq!(result, JsValue::String("Symbol(x)".to_string()));
        // …but `new String(sym)` is a TypeError.
        let result = crate::vortex_eval("new String(Symbol('x'))");
        assert!(
            matches!(result, Err(VortexError::TypeError(_))),
            "new String(Symbol) must throw TypeError, got {result:?}"
        );
    }
}
