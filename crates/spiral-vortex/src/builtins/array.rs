//! `Array` builtin — `Array.isArray`, `Array.from`, `Array.of`,
//! and the `Array.prototype` methods. Methods operate through
//! the interpreter's property machinery, so they work on arrays,
//! array-likes and Proxies of arrays alike.

use crate::error::VortexError;
use crate::value::object::{JsObject, PropDesc};
use crate::value::JsValue;
use crate::vm::interpreter::{first_arg, FlowError, Interpreter};
use std::cell::RefCell;
use std::rc::Rc;

/// Array.isArray(value) — true for arrays and Proxies of arrays.
pub fn is_array(value: &JsValue) -> bool {
    match value.as_object() {
        Some(obj) => obj.class() == "Array",
        None => false,
    }
}

/// Create a new empty Array object.
pub fn new_array() -> JsObject {
    let obj = JsObject::new("Array");
    obj.define_descriptor(
        "length",
        PropDesc::data_attrs(JsValue::Number(0.0), true, false, true),
    );
    obj
}

/// Push a value onto the end of an array object. Returns the new
/// length.
pub fn push(obj: &JsObject, value: JsValue) -> f64 {
    let len = match obj.get_own("length") {
        Some(JsValue::Number(n)) => n,
        _ => 0.0,
    };
    obj.set(len.to_string(), value);
    let new_len = len + 1.0;
    obj.define_descriptor(
        "length",
        PropDesc::data_attrs(JsValue::Number(new_len), true, false, true),
    );
    new_len
}

/// Pop the last value from an array object. Returns `None` if
/// the array is empty.
pub fn pop(obj: &JsObject) -> Option<JsValue> {
    let len = match obj.get_own("length") {
        Some(JsValue::Number(n)) => n,
        _ => return None,
    };
    if len <= 0.0 {
        return None;
    }
    let new_len = len - 1.0;
    let idx = new_len.to_string();
    let val = obj.get_own(&idx);
    obj.delete(&idx);
    obj.define_descriptor(
        "length",
        PropDesc::data_attrs(JsValue::Number(new_len), true, false, true),
    );
    val
}

fn type_error(message: impl Into<String>) -> FlowError {
    FlowError::Engine(VortexError::TypeError(message.into()))
}

fn array_len(interp: &mut Interpreter, this: &JsValue) -> Result<usize, FlowError> {
    if !this.is_object() {
        return Err(type_error("Array method called on a non-object"));
    }
    let length = interp.get_property(this, "length")?;
    let number = interp.to_number_value(&length)?;
    if !number.is_finite() || number <= 0.0 {
        return Ok(0);
    }
    Ok(number.trunc() as usize)
}

fn element(interp: &mut Interpreter, this: &JsValue, index: usize) -> Result<JsValue, FlowError> {
    interp.get_property(this, &index.to_string())
}

/// ArraySpeciesCreate (originalArray, 0): resolve the species
/// constructor from `originalArray.constructor[Symbol.species]`
/// (ECMA-262 §9.4.2.3). A non-array original falls back to the
/// intrinsic `Array`, as does an `undefined` `constructor` or a
/// nullish species on an object `constructor`. Any other
/// `constructor` (including `null` and primitives) throws
/// `TypeError`, as does a non-nullish non-constructor species.
/// The caller constructs the result with the returned
/// constructor (spec `Construct(species, « 0 »)`).
fn array_species_create(
    interp: &mut Interpreter,
    original: &JsValue,
) -> Result<JsValue, FlowError> {
    let array_ctor = interp
        .global_value("Array")
        .unwrap_or_else(|| interp.ctor_prototype("Array"));
    if !interp.is_array_value(original) {
        return Ok(array_ctor);
    }
    let ctor = interp.get_property(original, "constructor")?;
    if matches!(ctor, JsValue::Undefined) {
        return Ok(array_ctor);
    }
    if !ctor.is_object() {
        return Err(type_error("Array species constructor is not an object"));
    }
    let Some(species_key) = interp.well_known_key("species") else {
        return Ok(array_ctor);
    };
    let species = interp.get_property_key(&ctor, &species_key)?;
    if matches!(species, JsValue::Undefined | JsValue::Null) {
        return Ok(array_ctor);
    }
    if interp.is_constructor(&species) {
        Ok(species)
    } else {
        Err(type_error("Array species is not a constructor"))
    }
}

/// IsConcatSpreadable (O): `@@isConcatSpreadable` when present,
/// otherwise `Array.isArray(O)`; non-objects are never spread.
fn is_concat_spreadable(interp: &mut Interpreter, value: &JsValue) -> Result<bool, FlowError> {
    if !value.is_object() {
        return Ok(false);
    }
    let Some(key) = interp.well_known_key("isConcatSpreadable") else {
        return Ok(interp.is_array_value(value));
    };
    let spreadable = interp.get_property_key(value, &key)?;
    if matches!(spreadable, JsValue::Undefined) {
        Ok(interp.is_array_value(value))
    } else {
        Ok(spreadable.to_boolean())
    }
}

/// CreateDataPropertyOrThrow for one `concat` element on the
/// constructed species result: an own data property on an
/// ordinary object (refusing frozen or otherwise
/// non-extensible results and non-configurable existing
/// properties instead of silently mutating them), the property
/// machinery (Proxy traps included) otherwise.
fn define_concat_element(
    interp: &mut Interpreter,
    result: &JsValue,
    index: usize,
    value: JsValue,
) -> Result<(), FlowError> {
    let key = index.to_string();
    if let Some(obj) = result.as_object() {
        if obj.proxy().is_none() {
            match obj.own_descriptor(&key) {
                Some(existing) => {
                    if !existing.is_configurable() {
                        return Err(type_error(format!(
                            "Cannot define property {key} on the concat result"
                        )));
                    }
                }
                None => {
                    if !obj.is_extensible() {
                        return Err(type_error(format!(
                            "Cannot add property {key} on the concat result: object is not extensible"
                        )));
                    }
                }
            }
            obj.define_descriptor(&key, PropDesc::data(value));
            return Ok(());
        }
    }
    if !interp.set_property(result, &key, value)? {
        return Err(type_error(format!(
            "Cannot create property {key} on the concat result"
        )));
    }
    Ok(())
}

fn require_callback(
    interp: &Interpreter,
    value: &JsValue,
    what: &str,
) -> Result<JsValue, FlowError> {
    if interp.is_callable(value) {
        Ok(value.clone())
    } else {
        Err(type_error(format!("{what} callback is not a function")))
    }
}

fn define_method(obj: &JsObject, name: &str, value: JsValue) {
    obj.define_descriptor(name, PropDesc::data_attrs(value, true, false, true));
}

fn iterator_object(interp: &mut Interpreter, values: Vec<JsValue>) -> JsValue {
    let state = Rc::new(RefCell::new(0usize));
    let values_rc = Rc::new(values);
    let obj = interp.create_object("Array Iterator", Some(interp.object_prototype_value()));
    let next_state = state.clone();
    let next_values = values_rc.clone();
    let next = interp.make_native("next", 0, move |_interp, _this, _args, _is_new| {
        let mut index = next_state.borrow_mut();
        if *index >= next_values.len() {
            let done = JsValue::Object(JsObject::new("Object"));
            if let Some(done_obj) = done.as_object() {
                done_obj.set("value", JsValue::Undefined);
                done_obj.set("done", JsValue::Bool(true));
            }
            return Ok(done);
        }
        let value = next_values[*index].clone();
        *index += 1;
        drop(index);
        let result = JsValue::Object(JsObject::new("Object"));
        if let Some(result_obj) = result.as_object() {
            result_obj.set("value", value);
            result_obj.set("done", JsValue::Bool(false));
        }
        Ok(result)
    });
    if let Some(obj_ref) = obj.as_object() {
        obj_ref.define_descriptor("next", PropDesc::data_attrs(next, true, false, true));
    }
    obj
}

/// Build the result of `new Array(...)` on the preallocated
/// `this` the construct path supplies, so a subclass
/// prototype carried by that instance survives (the intrinsic
/// `ArrayCreate` step honours `newTarget`'s prototype).
/// Returns `None` when `this` is not an object.
fn constructed_array(this: &JsValue, elements: &[JsValue], length: f64) -> Option<JsValue> {
    let obj = this.as_object()?.clone();
    obj.set_class("Array");
    for (index, element) in elements.iter().enumerate() {
        obj.set(index.to_string(), element.clone());
    }
    obj.define_descriptor(
        "length",
        PropDesc::data_attrs(JsValue::Number(length), true, false, true),
    );
    Some(JsValue::Object(obj))
}

/// Register `Array` and `Array.prototype` into the globals.
pub(crate) fn install(interp: &mut Interpreter) {
    // Array.prototype is itself an (empty) array.
    let array_prototype_obj =
        JsObject::with_prototype("Array", Some(interp.object_prototype_value()));
    array_prototype_obj.define_descriptor(
        "length",
        PropDesc::data_attrs(JsValue::Number(0.0), true, false, true),
    );
    let array_prototype = JsValue::Object(array_prototype_obj.clone());

    let array_ctor = interp.make_native("Array", 1, |interp, this, args, is_new| {
        if args.is_empty() {
            if is_new {
                if let Some(result) = constructed_array(&this, &[], 0.0) {
                    return Ok(result);
                }
            }
            return Ok(interp.create_array(Vec::new()));
        }
        if args.len() == 1 {
            if let JsValue::Number(n) = &args[0] {
                let truncated = n.trunc();
                if truncated == *n && *n >= 0.0 && *n <= 4_294_967_295.0 {
                    if is_new {
                        if let Some(result) = constructed_array(&this, &[], truncated) {
                            return Ok(result);
                        }
                    }
                    let obj =
                        JsObject::with_prototype("Array", Some(interp.ctor_prototype("Array")));
                    obj.define_descriptor(
                        "length",
                        PropDesc::data_attrs(JsValue::Number(truncated), true, false, true),
                    );
                    return Ok(JsValue::Object(obj));
                }
                return Err(FlowError::Engine(VortexError::RangeError(
                    "Invalid array length".to_string(),
                )));
            }
            if is_new {
                if let Some(result) = constructed_array(&this, &args[0..1], 1.0) {
                    return Ok(result);
                }
            }
            return Ok(interp.create_array(vec![args[0].clone()]));
        }
        if is_new {
            if let Some(result) = constructed_array(&this, &args, args.len() as f64) {
                return Ok(result);
            }
        }
        Ok(interp.create_array(args.clone()))
    });
    if let Some(obj) = array_ctor.as_object().cloned() {
        obj.define_descriptor(
            "prototype",
            PropDesc::data_attrs(array_prototype.clone(), true, false, false),
        );
        array_prototype_obj.define_descriptor(
            "constructor",
            PropDesc::data_attrs(array_ctor.clone(), true, false, true),
        );
    }
    interp.define_global("Array", array_ctor.clone());
    let Some(ctor_obj) = array_ctor.as_object().cloned() else {
        return;
    };

    // `Array[Symbol.species]`: the getter returns `this`.
    if let Some(species_key) = interp.well_known_key("species") {
        let getter = interp.make_native("get [Symbol.species]", 0, |_i, this, _a, _n| {
            Ok(this.clone())
        });
        ctor_obj.define_descriptor_key(
            &species_key,
            PropDesc::accessor(Some(getter), None, false, true),
        );
    }

    let is_array_fn = interp.make_native("isArray", 1, |interp, _this, args, _is_new| {
        Ok(JsValue::Bool(interp.is_array_value(&first_arg(&args))))
    });
    define_method(&ctor_obj, "isArray", is_array_fn);

    let from_fn = interp.make_native("from", 1, |interp, _this, args, _is_new| {
        let source = first_arg(&args);
        let items = match interp.iterable_values(&source) {
            Ok(values) => values,
            Err(_) => {
                // Array-like fallback: numeric length + indices.
                let length = interp.get_property(&source, "length")?;
                let number = interp.to_number_value(&length)?;
                let len = if number.is_finite() && number > 0.0 {
                    number.trunc() as usize
                } else {
                    0
                };
                let mut values = Vec::new();
                for index in 0..len {
                    values.push(interp.get_property(&source, &index.to_string())?);
                }
                values
            }
        };
        let map_fn = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        if matches!(map_fn, JsValue::Undefined) {
            return Ok(interp.create_array(items));
        }
        let map_fn = require_callback(interp, &map_fn, "Array.from")?;
        let this_arg = args.get(2).cloned().unwrap_or(JsValue::Undefined);
        let mut out = Vec::new();
        for (index, item) in items.into_iter().enumerate() {
            out.push(interp.call_value(
                map_fn.clone(),
                this_arg.clone(),
                vec![item, JsValue::Number(index as f64)],
            )?);
        }
        Ok(interp.create_array(out))
    });
    define_method(&ctor_obj, "from", from_fn);

    let of_fn = interp.make_native("of", 0, |interp, _this, args, _is_new| {
        Ok(interp.create_array(args.clone()))
    });
    define_method(&ctor_obj, "of", of_fn);

    let proto = &array_prototype_obj;

    let push_fn = interp.make_native("push", 1, |interp, this, args, _is_new| {
        let mut len = array_len(interp, &this)? as f64;
        for value in args {
            interp.set_property(&this, &len.to_string(), value.clone())?;
            len += 1.0;
        }
        interp.set_property(&this, "length", JsValue::Number(len))?;
        Ok(JsValue::Number(len))
    });
    define_method(proto, "push", push_fn);

    let pop_fn = interp.make_native("pop", 0, |interp, this, _args, _is_new| {
        let len = array_len(interp, &this)?;
        if len == 0 {
            interp.set_property(&this, "length", JsValue::Number(0.0))?;
            return Ok(JsValue::Undefined);
        }
        let value = element(interp, &this, len - 1)?;
        interp.delete_property(&this, &(len - 1).to_string())?;
        interp.set_property(&this, "length", JsValue::Number((len - 1) as f64))?;
        Ok(value)
    });
    define_method(proto, "pop", pop_fn);

    let shift_fn = interp.make_native("shift", 0, |interp, this, _args, _is_new| {
        let len = array_len(interp, &this)?;
        if len == 0 {
            interp.set_property(&this, "length", JsValue::Number(0.0))?;
            return Ok(JsValue::Undefined);
        }
        let first = element(interp, &this, 0)?;
        for index in 1..len {
            let value = element(interp, &this, index)?;
            if interp.has_property(&this, &index.to_string())? {
                interp.set_property(&this, &(index - 1).to_string(), value)?;
            } else {
                interp.delete_property(&this, &(index - 1).to_string())?;
            }
        }
        interp.delete_property(&this, &(len - 1).to_string())?;
        interp.set_property(&this, "length", JsValue::Number((len - 1) as f64))?;
        Ok(first)
    });
    define_method(proto, "shift", shift_fn);

    let unshift_fn = interp.make_native("unshift", 1, |interp, this, args, _is_new| {
        let len = array_len(interp, &this)?;
        let count = args.len();
        for index in (0..len).rev() {
            let value = element(interp, &this, index)?;
            if interp.has_property(&this, &index.to_string())? {
                interp.set_property(&this, &(index + count).to_string(), value)?;
            } else {
                interp.delete_property(&this, &(index + count).to_string())?;
            }
        }
        for (offset, value) in args.iter().enumerate() {
            interp.set_property(&this, &offset.to_string(), value.clone())?;
        }
        interp.set_property(&this, "length", JsValue::Number((len + count) as f64))?;
        Ok(JsValue::Number((len + count) as f64))
    });
    define_method(proto, "unshift", unshift_fn);

    let join_fn = interp.make_native("join", 1, |interp, this, args, _is_new| {
        let separator = match args.first() {
            None | Some(JsValue::Undefined) => ",".to_string(),
            Some(value) => interp.to_js_string(value)?,
        };
        let len = array_len(interp, &this)?;
        let mut parts: Vec<String> = Vec::new();
        for index in 0..len {
            let value = element(interp, &this, index)?;
            if matches!(value, JsValue::Undefined | JsValue::Null) {
                parts.push(String::new());
            } else {
                parts.push(interp.to_js_string(&value)?);
            }
        }
        Ok(JsValue::String(parts.join(&separator)))
    });
    define_method(proto, "join", join_fn);

    let to_string_fn = interp.make_native("toString", 0, |interp, this, _args, _is_new| {
        if !this.is_object() {
            return Err(type_error(
                "Array.prototype.toString called on a non-object",
            ));
        }
        let len = array_len(interp, &this)?;
        let mut parts: Vec<String> = Vec::new();
        for index in 0..len {
            let value = element(interp, &this, index)?;
            if matches!(value, JsValue::Undefined | JsValue::Null) {
                parts.push(String::new());
            } else {
                parts.push(interp.to_js_string(&value)?);
            }
        }
        Ok(JsValue::String(parts.join(",")))
    });
    define_method(proto, "toString", to_string_fn);

    let slice_fn = interp.make_native("slice", 2, |interp, this, args, _is_new| {
        let len = array_len(interp, &this)? as i64;
        let start_arg = args.first().cloned().unwrap_or(JsValue::Undefined);
        let start_num = interp.to_number_value(&start_arg)?;
        let mut start = relative_index(start_num, len);
        let end_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let end = if matches!(end_arg, JsValue::Undefined) {
            len
        } else {
            relative_index(interp.to_number_value(&end_arg)?, len)
        };
        if start > end {
            start = end;
        }
        let obj = JsObject::with_prototype("Array", Some(interp.ctor_prototype("Array")));
        let mut out_len = 0usize;
        for index in start..end {
            if index < 0 {
                continue;
            }
            let from = index as usize;
            if interp.has_property(&this, &from.to_string())? {
                let value = element(interp, &this, from)?;
                obj.set(out_len.to_string(), value);
            }
            out_len += 1;
        }
        obj.define_descriptor(
            "length",
            PropDesc::data_attrs(JsValue::Number(out_len as f64), true, false, true),
        );
        Ok(JsValue::Object(obj))
    });
    define_method(proto, "slice", slice_fn);

    let concat_fn = interp.make_native("concat", 1, |interp, this, args, _is_new| {
        // `ToObject(this)` first (§23.1.3.3 step 1): primitive
        // receivers are boxed, so `concat.call(42)` yields a
        // `Number` wrapper element and a string receiver can
        // be spread via `String.prototype[@@isConcatSpreadable]`.
        let this_object =
            crate::builtins::object::require_object(interp, &this, "Array.prototype.concat")?;
        // ArraySpeciesCreate(O, 0) constructs the species
        // result before any IsConcatSpreadable lookup (§23.1.3.3).
        let species_ctor = array_species_create(interp, &this_object)?;
        let result = interp.construct_value(species_ctor, vec![JsValue::Number(0.0)])?;
        if !result.is_object() {
            return Err(type_error(
                "Array species constructor did not return an object",
            ));
        }
        let mut n = 0usize;
        for value in std::iter::once(&this_object).chain(args.iter()) {
            if is_concat_spreadable(interp, value)? {
                let len = array_len(interp, value)?;
                for index in 0..len {
                    if interp.has_property(value, &index.to_string())? {
                        let element_value = element(interp, value, index)?;
                        define_concat_element(interp, &result, n, element_value)?;
                    }
                    n += 1;
                }
            } else {
                define_concat_element(interp, &result, n, value.clone())?;
                n += 1;
            }
        }
        // `Set(A, "length", n, true)`: ordinary assignment
        // semantics, so a species prototype `length` setter
        // runs and a rejected write throws.
        if !interp.set_property(&result, "length", JsValue::Number(n as f64))? {
            return Err(type_error(
                "Cannot set property length on the concat result",
            ));
        }
        Ok(result)
    });
    define_method(proto, "concat", concat_fn);

    let index_of_fn = interp.make_native("indexOf", 1, |interp, this, args, _is_new| {
        let len = array_len(interp, &this)?;
        let needle = first_arg(&args);
        let from = match args.get(1) {
            None | Some(JsValue::Undefined) => 0i64,
            Some(value) => interp.to_number_value(value)? as i64,
        };
        let start = if from >= 0 {
            from as usize
        } else {
            let rel = len as i64 + from;
            if rel < 0 {
                0
            } else {
                rel as usize
            }
        };
        for index in start..len {
            if !interp.has_property(&this, &index.to_string())? {
                continue;
            }
            let value = element(interp, &this, index)?;
            if value.strict_eq(&needle) {
                return Ok(JsValue::Number(index as f64));
            }
        }
        Ok(JsValue::Number(-1.0))
    });
    define_method(proto, "indexOf", index_of_fn);

    let includes_fn = interp.make_native("includes", 1, |interp, this, args, _is_new| {
        let len = array_len(interp, &this)?;
        let needle = first_arg(&args);
        let from = match args.get(1) {
            None | Some(JsValue::Undefined) => 0i64,
            Some(value) => interp.to_number_value(value)? as i64,
        };
        let start = if from >= 0 {
            from as usize
        } else {
            let rel = len as i64 + from;
            if rel < 0 {
                0
            } else {
                rel as usize
            }
        };
        for index in start..len {
            let value = element(interp, &this, index)?;
            let same = value.strict_eq(&needle)
                || (matches!(&value, JsValue::Number(n) if n.is_nan())
                    && matches!(&needle, JsValue::Number(n) if n.is_nan()));
            if same {
                return Ok(JsValue::Bool(true));
            }
        }
        Ok(JsValue::Bool(false))
    });
    define_method(proto, "includes", includes_fn);

    let for_each_fn = interp.make_native("forEach", 1, |interp, this, args, _is_new| {
        let len = array_len(interp, &this)?;
        let callback = require_callback(interp, &first_arg(&args), "forEach")?;
        let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        for index in 0..len {
            if !interp.has_property(&this, &index.to_string())? {
                continue;
            }
            let value = element(interp, &this, index)?;
            interp.call_value(
                callback.clone(),
                this_arg.clone(),
                vec![value, JsValue::Number(index as f64), this.clone()],
            )?;
        }
        Ok(JsValue::Undefined)
    });
    define_method(proto, "forEach", for_each_fn);

    let map_fn = interp.make_native("map", 1, |interp, this, args, _is_new| {
        let len = array_len(interp, &this)?;
        let callback = require_callback(interp, &first_arg(&args), "map")?;
        let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let obj = JsObject::with_prototype("Array", Some(interp.ctor_prototype("Array")));
        for index in 0..len {
            if !interp.has_property(&this, &index.to_string())? {
                continue;
            }
            let value = element(interp, &this, index)?;
            let mapped = interp.call_value(
                callback.clone(),
                this_arg.clone(),
                vec![value, JsValue::Number(index as f64), this.clone()],
            )?;
            obj.set(index.to_string(), mapped);
        }
        obj.define_descriptor(
            "length",
            PropDesc::data_attrs(JsValue::Number(len as f64), true, false, true),
        );
        Ok(JsValue::Object(obj))
    });
    define_method(proto, "map", map_fn);

    let filter_fn = interp.make_native("filter", 1, |interp, this, args, _is_new| {
        let len = array_len(interp, &this)?;
        let callback = require_callback(interp, &first_arg(&args), "filter")?;
        let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let mut out = Vec::new();
        for index in 0..len {
            if !interp.has_property(&this, &index.to_string())? {
                continue;
            }
            let value = element(interp, &this, index)?;
            let keep = interp.call_value(
                callback.clone(),
                this_arg.clone(),
                vec![value.clone(), JsValue::Number(index as f64), this.clone()],
            )?;
            if keep.to_boolean() {
                out.push(value);
            }
        }
        Ok(interp.create_array(out))
    });
    define_method(proto, "filter", filter_fn);

    let find_fn = interp.make_native("find", 1, |interp, this, args, _is_new| {
        let len = array_len(interp, &this)?;
        let callback = require_callback(interp, &first_arg(&args), "find")?;
        let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        for index in 0..len {
            let value = element(interp, &this, index)?;
            let hit = interp.call_value(
                callback.clone(),
                this_arg.clone(),
                vec![value.clone(), JsValue::Number(index as f64), this.clone()],
            )?;
            if hit.to_boolean() {
                return Ok(value);
            }
        }
        Ok(JsValue::Undefined)
    });
    define_method(proto, "find", find_fn);

    let find_index_fn = interp.make_native("findIndex", 1, |interp, this, args, _is_new| {
        let len = array_len(interp, &this)?;
        let callback = require_callback(interp, &first_arg(&args), "findIndex")?;
        let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        for index in 0..len {
            let value = element(interp, &this, index)?;
            let hit = interp.call_value(
                callback.clone(),
                this_arg.clone(),
                vec![value, JsValue::Number(index as f64), this.clone()],
            )?;
            if hit.to_boolean() {
                return Ok(JsValue::Number(index as f64));
            }
        }
        Ok(JsValue::Number(-1.0))
    });
    define_method(proto, "findIndex", find_index_fn);

    let some_fn = interp.make_native("some", 1, |interp, this, args, _is_new| {
        let len = array_len(interp, &this)?;
        let callback = require_callback(interp, &first_arg(&args), "some")?;
        let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        for index in 0..len {
            if !interp.has_property(&this, &index.to_string())? {
                continue;
            }
            let value = element(interp, &this, index)?;
            let hit = interp.call_value(
                callback.clone(),
                this_arg.clone(),
                vec![value, JsValue::Number(index as f64), this.clone()],
            )?;
            if hit.to_boolean() {
                return Ok(JsValue::Bool(true));
            }
        }
        Ok(JsValue::Bool(false))
    });
    define_method(proto, "some", some_fn);

    let every_fn = interp.make_native("every", 1, |interp, this, args, _is_new| {
        let len = array_len(interp, &this)?;
        let callback = require_callback(interp, &first_arg(&args), "every")?;
        let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        for index in 0..len {
            if !interp.has_property(&this, &index.to_string())? {
                continue;
            }
            let value = element(interp, &this, index)?;
            let hit = interp.call_value(
                callback.clone(),
                this_arg.clone(),
                vec![value, JsValue::Number(index as f64), this.clone()],
            )?;
            if !hit.to_boolean() {
                return Ok(JsValue::Bool(false));
            }
        }
        Ok(JsValue::Bool(true))
    });
    define_method(proto, "every", every_fn);

    let reduce_fn = interp.make_native("reduce", 1, |interp, this, args, _is_new| {
        let len = array_len(interp, &this)?;
        let callback = require_callback(interp, &first_arg(&args), "reduce")?;
        let mut index = 0usize;
        let mut accumulator = match args.get(1) {
            Some(value) => value.clone(),
            None => {
                let mut found = false;
                let mut initial = JsValue::Undefined;
                while index < len {
                    if interp.has_property(&this, &index.to_string())? {
                        initial = element(interp, &this, index)?;
                        found = true;
                        index += 1;
                        break;
                    }
                    index += 1;
                }
                if !found {
                    return Err(type_error("Reduce of empty array with no initial value"));
                }
                initial
            }
        };
        while index < len {
            if interp.has_property(&this, &index.to_string())? {
                let value = element(interp, &this, index)?;
                accumulator = interp.call_value(
                    callback.clone(),
                    JsValue::Undefined,
                    vec![
                        accumulator,
                        value,
                        JsValue::Number(index as f64),
                        this.clone(),
                    ],
                )?;
            }
            index += 1;
        }
        Ok(accumulator)
    });
    define_method(proto, "reduce", reduce_fn);

    let reduce_right_fn = interp.make_native("reduceRight", 1, |interp, this, args, _is_new| {
        let len = array_len(interp, &this)?;
        let callback = require_callback(interp, &first_arg(&args), "reduceRight")?;
        let mut index = len as i64 - 1;
        let mut accumulator = match args.get(1) {
            Some(value) => value.clone(),
            None => {
                let mut found = false;
                let mut initial = JsValue::Undefined;
                while index >= 0 {
                    if interp.has_property(&this, &(index as usize).to_string())? {
                        initial = element(interp, &this, index as usize)?;
                        found = true;
                        index -= 1;
                        break;
                    }
                    index -= 1;
                }
                if !found {
                    return Err(type_error("Reduce of empty array with no initial value"));
                }
                initial
            }
        };
        while index >= 0 {
            if interp.has_property(&this, &(index as usize).to_string())? {
                let value = element(interp, &this, index as usize)?;
                accumulator = interp.call_value(
                    callback.clone(),
                    JsValue::Undefined,
                    vec![
                        accumulator,
                        value,
                        JsValue::Number(index as f64),
                        this.clone(),
                    ],
                )?;
            }
            index -= 1;
        }
        Ok(accumulator)
    });
    define_method(proto, "reduceRight", reduce_right_fn);

    let fill_fn = interp.make_native("fill", 1, |interp, this, args, _is_new| {
        let len = array_len(interp, &this)? as i64;
        let value = first_arg(&args);
        let start_num = match args.get(1) {
            None | Some(JsValue::Undefined) => 0.0,
            Some(v) => interp.to_number_value(v)?,
        };
        let start = relative_index(start_num, len);
        let end_num = match args.get(2) {
            None | Some(JsValue::Undefined) => len as f64,
            Some(v) => interp.to_number_value(v)?,
        };
        let end = relative_index(end_num, len);
        for index in start.max(0)..end.max(0) {
            interp.set_property(&this, &(index as usize).to_string(), value.clone())?;
        }
        Ok(this)
    });
    define_method(proto, "fill", fill_fn);

    let reverse_fn = interp.make_native("reverse", 0, |interp, this, _args, _is_new| {
        let len = array_len(interp, &this)?;
        let mut lower = 0usize;
        while lower < len / 2 {
            let upper = len - 1 - lower;
            let low_value = element(interp, &this, lower)?;
            let high_value = element(interp, &this, upper)?;
            let low_has = interp.has_property(&this, &lower.to_string())?;
            let high_has = interp.has_property(&this, &upper.to_string())?;
            if low_has {
                interp.set_property(&this, &upper.to_string(), low_value)?;
            } else {
                interp.delete_property(&this, &upper.to_string())?;
            }
            if high_has {
                interp.set_property(&this, &lower.to_string(), high_value)?;
            } else {
                interp.delete_property(&this, &lower.to_string())?;
            }
            lower += 1;
        }
        Ok(this)
    });
    define_method(proto, "reverse", reverse_fn);

    let flat_fn = interp.make_native("flat", 1, |interp, this, args, _is_new| {
        let depth_arg = args.first().cloned().unwrap_or(JsValue::Undefined);
        let depth_num = if matches!(depth_arg, JsValue::Undefined) {
            1.0
        } else {
            interp.to_number_value(&depth_arg)?
        };
        let depth = if depth_num.is_nan() || depth_num <= 0.0 {
            0usize
        } else {
            depth_num.trunc() as usize
        };
        let len = array_len(interp, &this)?;
        let mut out: Vec<JsValue> = Vec::new();
        for index in 0..len {
            if !interp.has_property(&this, &index.to_string())? {
                continue;
            }
            let item = element(interp, &this, index)?;
            flatten_into(interp, &item, depth, &mut out)?;
        }
        Ok(interp.create_array(out))
    });
    define_method(proto, "flat", flat_fn);

    let flat_map_fn = interp.make_native("flatMap", 1, |interp, this, args, _is_new| {
        let len = array_len(interp, &this)?;
        let callback = require_callback(interp, &first_arg(&args), "flatMap")?;
        let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let mut out: Vec<JsValue> = Vec::new();
        for index in 0..len {
            if !interp.has_property(&this, &index.to_string())? {
                continue;
            }
            let value = element(interp, &this, index)?;
            let mapped = interp.call_value(
                callback.clone(),
                this_arg.clone(),
                vec![value, JsValue::Number(index as f64), this.clone()],
            )?;
            flatten_into(interp, &mapped, 1, &mut out)?;
        }
        Ok(interp.create_array(out))
    });
    define_method(proto, "flatMap", flat_map_fn);

    let sort_fn = interp.make_native("sort", 1, |interp, this, args, _is_new| {
        let len = array_len(interp, &this)?;
        let compare = match args.first() {
            None | Some(JsValue::Undefined) => None,
            Some(value) => Some(require_callback(interp, value, "sort")?),
        };
        let mut values: Vec<(usize, JsValue)> = Vec::new();
        for index in 0..len {
            if interp.has_property(&this, &index.to_string())? {
                values.push((index, element(interp, &this, index)?));
            }
        }
        // Insertion sort with the JS comparator protocol; array
        // sizes here are small. Undefined elements sort last
        // without invoking the comparator (spec behaviour).
        let mut defined: Vec<JsValue> = Vec::new();
        let mut undefined_count = 0usize;
        for (_, value) in &values {
            if matches!(value, JsValue::Undefined) {
                undefined_count += 1;
            } else {
                defined.push(value.clone());
            }
        }
        for i in 1..defined.len() {
            let mut j = i;
            while j > 0 {
                let order = compare_values(interp, compare.as_ref(), &defined[j - 1], &defined[j])?;
                if order <= 0.0 {
                    break;
                }
                defined.swap(j - 1, j);
                j -= 1;
            }
        }
        let mut write = 0usize;
        for value in &defined {
            interp.set_property(&this, &write.to_string(), value.clone())?;
            write += 1;
        }
        for _ in 0..undefined_count {
            interp.set_property(&this, &write.to_string(), JsValue::Undefined)?;
            write += 1;
        }
        while write < len {
            interp.delete_property(&this, &write.to_string())?;
            write += 1;
        }
        Ok(this)
    });
    define_method(proto, "sort", sort_fn);

    install_iterators(interp, proto);
}

fn compare_values(
    interp: &mut Interpreter,
    compare: Option<&JsValue>,
    left: &JsValue,
    right: &JsValue,
) -> Result<f64, FlowError> {
    match compare {
        Some(callback) => {
            let result = interp.call_value(
                callback.clone(),
                JsValue::Undefined,
                vec![left.clone(), right.clone()],
            )?;
            let number = interp.to_number_value(&result)?;
            if number.is_nan() {
                Ok(0.0)
            } else {
                Ok(number)
            }
        }
        None => {
            let ls = interp.to_js_string(left)?;
            let rs = interp.to_js_string(right)?;
            if ls < rs {
                Ok(-1.0)
            } else if ls > rs {
                Ok(1.0)
            } else {
                Ok(0.0)
            }
        }
    }
}

fn flatten_into(
    interp: &mut Interpreter,
    value: &JsValue,
    depth: usize,
    out: &mut Vec<JsValue>,
) -> Result<(), FlowError> {
    if depth > 0 && interp.is_array_value(value) {
        let len = array_len(interp, value)?;
        for index in 0..len {
            if interp.has_property(value, &index.to_string())? {
                let item = element(interp, value, index)?;
                flatten_into(interp, &item, depth - 1, out)?;
            }
        }
    } else {
        out.push(value.clone());
    }
    Ok(())
}

fn relative_index(number: f64, len: i64) -> i64 {
    if number.is_nan() {
        return 0;
    }
    let truncated = number.trunc();
    if truncated < 0.0 {
        let rel = len + truncated as i64;
        if rel < 0 {
            0
        } else {
            rel
        }
    } else if truncated > len as f64 {
        len
    } else {
        truncated as i64
    }
}

fn install_iterators(interp: &mut Interpreter, proto: &JsObject) {
    let values_fn = interp.make_native("values", 0, |interp, this, _args, _is_new| {
        let len = array_len(interp, &this)?;
        let mut values = Vec::new();
        for index in 0..len {
            values.push(element(interp, &this, index)?);
        }
        Ok(iterator_object(interp, values))
    });
    // `Array.prototype[Symbol.iterator]` is the same function
    // object as `values` (spec intrinsic sharing).
    if let Some(key) = interp.well_known_key("iterator") {
        proto.define_descriptor_key(
            &key,
            PropDesc::data_attrs(values_fn.clone(), true, false, true),
        );
    }
    define_method(proto, "values", values_fn);

    let keys_fn = interp.make_native("keys", 0, |interp, this, _args, _is_new| {
        let len = array_len(interp, &this)?;
        let values: Vec<JsValue> = (0..len).map(|i| JsValue::Number(i as f64)).collect();
        Ok(iterator_object(interp, values))
    });
    define_method(proto, "keys", keys_fn);

    let entries_fn = interp.make_native("entries", 0, |interp, this, _args, _is_new| {
        let len = array_len(interp, &this)?;
        let mut values = Vec::new();
        for index in 0..len {
            let value = element(interp, &this, index)?;
            values.push(interp.create_array(vec![JsValue::Number(index as f64), value]));
        }
        Ok(iterator_object(interp, values))
    });
    define_method(proto, "entries", entries_fn);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_array() {
        assert!(is_array(&JsValue::Object(new_array())));
        assert!(!is_array(&JsValue::Number(1.0)));
    }

    #[test]
    fn test_push_pop() {
        let arr = new_array();
        push(&arr, JsValue::Number(1.0));
        push(&arr, JsValue::Number(2.0));
        assert_eq!(arr.get_own("length"), Some(JsValue::Number(2.0)));

        let val = pop(&arr);
        assert_eq!(val, Some(JsValue::Number(2.0)));
        assert_eq!(arr.get_own("length"), Some(JsValue::Number(1.0)));
    }

    #[test]
    fn test_pop_empty() {
        let arr = new_array();
        assert!(pop(&arr).is_none());
    }

    #[test]
    fn test_array_methods_via_eval() {
        let result = crate::vortex_eval(
            "var a = [3, 1, 2]; a.push(4); a.sort(); a.join('-') + ':' + a.length",
        )
        .expect("array methods");
        assert_eq!(result, JsValue::String("1-2-3-4:4".to_string()));
    }

    fn eval_bool(script: &str) -> bool {
        match crate::vortex_eval(script) {
            Ok(JsValue::Bool(b)) => b,
            other => panic!("expected bool from {script:?}, got {other:?}"),
        }
    }

    #[test]
    fn concat_species_nullish_falls_back_to_array() {
        for species in ["undefined", "null"] {
            let script = format!(
                "var a = [1, 2]; function C() {{}} C[Symbol.species] = {species}; \
                 a.constructor = C; var r = a.concat(3); \
                 Object.getPrototypeOf(r) === Array.prototype && r instanceof Array \
                 && !(r instanceof C) && r.length === 3 && r[0] === 1 && r[2] === 3"
            );
            assert!(eval_bool(&script), "{script:?}");
        }
        // An `undefined` `constructor` also falls back to
        // %Array% (§9.4.2.3 step 6).
        assert!(eval_bool(
            "var a = [1]; a.constructor = undefined; var r = a.concat(2); \
             Object.getPrototypeOf(r) === Array.prototype && r.length === 2"
        ));
    }

    #[test]
    fn concat_species_non_object_constructor_throws() {
        // §9.4.2.3: only `undefined` falls back directly; any
        // other non-object `constructor` (including `null`
        // and numbers) is a TypeError, not %Array%.
        for ctor in ["42", "null", "'x'"] {
            let script = format!("var a = [1]; a.constructor = {ctor}; a.concat(2)");
            let result = crate::vortex_eval(&script);
            assert!(
                matches!(result, Err(VortexError::TypeError(_))),
                "constructor {ctor} must throw TypeError, got {result:?}"
            );
        }
    }

    #[test]
    fn concat_species_read_from_non_constructor_object() {
        // §9.4.2.3 step 5: an object `constructor` need not
        // itself be a constructor; its `@@species` is read.
        assert!(eval_bool(
            "function MyArr(len) { this.made = true; } \
             var a = [1]; a.constructor = { [Symbol.species]: MyArr }; \
             var r = a.concat(2); \
             r instanceof MyArr && r.made === true && r.length === 2 \
             && r[0] === 1 && r[1] === 2"
        ));
        let result = crate::vortex_eval(
            "var a = [1]; a.constructor = { [Symbol.species]: 42 }; a.concat(2)",
        );
        assert!(
            matches!(result, Err(VortexError::TypeError(_))),
            "non-constructor species on an object must throw TypeError, got {result:?}"
        );
    }

    #[test]
    fn concat_boxes_primitive_receiver() {
        // ToObject(this): a number receiver becomes a Number
        // wrapper element, and a spreadable string receiver
        // spreads into characters.
        assert!(eval_bool(
            "var r = Array.prototype.concat.call(42); \
             typeof r[0] === 'object' && r[0] instanceof Number \
             && Number(r[0]) === 42 && r.length === 1"
        ));
        assert!(eval_bool(
            "String.prototype[Symbol.isConcatSpreadable] = true; \
             var r = Array.prototype.concat.call('ab'); \
             r.length === 2 && r[0] === 'a' && r[1] === 'b'"
        ));
    }

    #[test]
    fn concat_frozen_species_result_throws() {
        let result = crate::vortex_eval(
            "function C() { Object.freeze(this); } C[Symbol.species] = C; \
             var a = [1]; a.constructor = C; a.concat(2)",
        );
        assert!(
            matches!(result, Err(VortexError::TypeError(_))),
            "concat into a frozen species result must throw TypeError, got {result:?}"
        );
    }

    #[test]
    fn concat_length_write_uses_setter() {
        // The final length goes through Set, so a species
        // prototype `length` setter runs instead of being
        // overwritten by a direct definition.
        assert!(eval_bool(
            "var seen = []; function C() {} \
             Object.defineProperty(C.prototype, 'length', \
               { set: function (v) { seen.push(v); }, configurable: true }); \
             C[Symbol.species] = C; var a = [1]; a.constructor = C; \
             var r = a.concat(2); \
             seen.length === 1 && seen[0] === 2 && r[0] === 1 && r[1] === 2"
        ));
    }

    #[test]
    fn array_subclass_explicit_constructor_keeps_array_class() {
        assert!(eval_bool(
            "class MyArray extends Array { constructor(...args) { super(...args); } } \
             var m = new MyArray(1, 2); \
             Array.isArray(m) && m.length === 2 && m[0] === 1 && m[1] === 2 \
             && m instanceof MyArray"
        ));
        assert!(eval_bool(
            "class MyArray extends Array { constructor(...args) { super(...args); } } \
             var m = new MyArray(1, 2); var r = m.concat(3); \
             Array.isArray(r) && r instanceof MyArray && r.length === 3 && r[2] === 3"
        ));
    }

    #[test]
    fn concat_species_non_constructor_throws() {
        let result = crate::vortex_eval(
            "var a = [1]; function C() {} C[Symbol.species] = 42; \
             a.constructor = C; a.concat(2)",
        );
        assert!(
            matches!(result, Err(VortexError::TypeError(_))),
            "non-constructor species must throw TypeError, got {result:?}"
        );
    }

    #[test]
    fn concat_constructs_species_constructor() {
        assert!(eval_bool(
            "var calls = []; function C(len) { calls.push(len); this.made = true; } \
             C[Symbol.species] = C; var a = [1, 2]; a.constructor = C; \
             var r = a.concat(3); \
             calls.length === 1 && calls[0] === 0 && r.made === true \
             && r instanceof C && r.length === 3 && r[0] === 1 && r[2] === 3"
        ));
        // An Array subclass species keeps its prototype
        // through construction.
        assert!(eval_bool(
            "class MyArray extends Array {} var a = [1]; a.constructor = MyArray; \
             var r = a.concat(2); \
             r instanceof MyArray && Array.isArray(r) && r.length === 2 && r[1] === 2"
        ));
        assert!(eval_bool(
            "class MyArray extends Array {} var m = new MyArray(1, 2); \
             var r = m.concat(3); \
             r instanceof MyArray && r.length === 3 && r[0] === 1 && r[2] === 3"
        ));
    }

    #[test]
    fn concat_preserves_holes() {
        assert!(eval_bool(
            "var h = [1, , 3]; var r = h.concat(4); \
             r.length === 4 && !(1 in r) && r[2] === 3 && r[3] === 4"
        ));
    }

    #[test]
    fn array_species_descriptor_is_configurable() {
        assert!(eval_bool(
            "var d = Object.getOwnPropertyDescriptor(Array, Symbol.species); \
             d.configurable === true && d.enumerable === false \
             && typeof d.get === 'function' && d.set === undefined"
        ));
    }
}
