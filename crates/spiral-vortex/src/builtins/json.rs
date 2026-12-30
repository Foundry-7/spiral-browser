//! `JSON` builtin: `JSON.parse` (with optional reviver) and
//! `JSON.stringify` (with optional replacer function/array and
//! spacing), implemented directly over interpreter values.

use crate::error::VortexError;
use crate::value::object::JsObject;
use crate::value::JsValue;
use crate::vm::interpreter::{first_arg, FlowError, Interpreter};

fn syntax_error(message: impl Into<String>) -> FlowError {
    FlowError::Engine(VortexError::SyntaxError(message.into()))
}

fn type_error(message: impl Into<String>) -> FlowError {
    FlowError::Engine(VortexError::TypeError(message.into()))
}

/// Register the `JSON` object.
pub(crate) fn install(interp: &mut Interpreter) {
    let obj = JsObject::with_prototype("JSON", Some(interp.object_prototype_value()));
    let parse = interp.make_native("parse", 2, |interp, _t, args, _n| {
        let text_value = first_arg(&args);
        let text = interp.to_js_string(&text_value)?;
        let parsed = JsonParser::parse(&text)?;
        let reviver = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        if interp.is_callable(&reviver) {
            let holder = interp.create_object("Object", Some(interp.object_prototype_value()));
            if let Some(holder_obj) = holder.as_object() {
                holder_obj.set("", parsed);
            }
            return revive(interp, &reviver, &holder, "");
        }
        Ok(parsed)
    });
    obj.define_descriptor(
        "parse",
        crate::value::object::PropDesc::data_attrs(parse, true, false, true),
    );
    let stringify = interp.make_native("stringify", 3, |interp, _t, args, _n| {
        let value = first_arg(&args);
        let replacer = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        let space_value = args.get(2).cloned().unwrap_or(JsValue::Undefined);
        stringify_value(interp, &value, &replacer, &space_value, "")
    });
    obj.define_descriptor(
        "stringify",
        crate::value::object::PropDesc::data_attrs(stringify, true, false, true),
    );
    interp.define_global("JSON", JsValue::Object(obj));
}

fn revive(
    interp: &mut Interpreter,
    reviver: &JsValue,
    holder: &JsValue,
    key: &str,
) -> Result<JsValue, FlowError> {
    let mut value = interp.get_property(holder, key)?;
    if value.is_object() {
        if interp.is_array_value(&value) {
            let len = interp
                .array_like_values(&value)
                .map(|v| v.len())
                .unwrap_or(0);
            for index in 0..len {
                let child_key = index.to_string();
                let revived = revive(interp, reviver, &value, &child_key)?;
                if matches!(revived, JsValue::Undefined) {
                    interp.delete_property(&value, &child_key)?;
                } else {
                    interp.set_property(&value, &child_key, revived)?;
                }
            }
            value = interp.get_property(holder, key)?;
        } else {
            let keys = interp.enumerable_own_keys(&value.clone())?;
            for child_key in keys {
                let revived = revive(interp, reviver, &value, &child_key)?;
                if matches!(revived, JsValue::Undefined) {
                    interp.delete_property(&value, &child_key)?;
                } else {
                    interp.set_property(&value, &child_key, revived)?;
                }
            }
            value = interp.get_property(holder, key)?;
        }
    }
    interp.call_value(
        reviver.clone(),
        holder.clone(),
        vec![JsValue::String(key.to_string()), value],
    )
}

fn stringify_value(
    interp: &mut Interpreter,
    value: &JsValue,
    replacer: &JsValue,
    space: &JsValue,
    key: &str,
) -> Result<JsValue, FlowError> {
    let indent = space_string(interp, space)?;
    let holder = interp.create_object("Object", Some(interp.object_prototype_value()));
    if let Some(holder_obj) = holder.as_object() {
        holder_obj.set(key.to_string(), value.clone());
    }
    let replacer_array: Option<Vec<String>> = if interp.is_array_value(replacer) {
        let mut keys = Vec::new();
        for item in interp.iterable_values(replacer)? {
            match &item {
                JsValue::String(s) => keys.push(s.clone()),
                JsValue::Number(_) => keys.push(interp.to_js_string(&item)?),
                _ => {}
            }
        }
        Some(keys)
    } else {
        None
    };
    let mut state = StringifyState {
        replacer_fn: if interp.is_callable(replacer) {
            Some(replacer.clone())
        } else {
            None
        },
        replacer_array,
        indent,
        gap: Vec::new(),
        active: Vec::new(),
    };
    let initial = interp.get_property(&holder, key)?;
    let serialized = state.serialize(interp, &holder, key, &initial)?;
    match serialized {
        Some(text) => Ok(JsValue::String(text)),
        None => Ok(JsValue::Undefined),
    }
}

/// Crate-internal JSON stringify used by the storage bindings to
/// encode IndexedDB record values as JSON object text.
pub(crate) fn stringify_to_text(
    interp: &mut Interpreter,
    value: &JsValue,
) -> Result<Option<String>, FlowError> {
    let result = stringify_value(interp, value, &JsValue::Undefined, &JsValue::Undefined, "")?;
    match result {
        JsValue::String(text) => Ok(Some(text)),
        JsValue::Undefined => Ok(None),
        other => interp.to_js_string(&other).map(Some),
    }
}

/// Crate-internal JSON parse used by the storage bindings to
/// decode IndexedDB record values.
pub(crate) fn parse_json_text(text: &str) -> Result<JsValue, FlowError> {
    JsonParser::parse(text)
}

fn space_string(interp: &mut Interpreter, space: &JsValue) -> Result<String, FlowError> {
    match space {
        JsValue::Number(n) => {
            let count = if n.is_nan() { 0 } else { (*n as usize).min(10) };
            Ok(" ".repeat(count))
        }
        JsValue::String(s) => Ok(s.chars().take(10).collect()),
        JsValue::Object(_) | JsValue::Function(_) => {
            let value_of = interp.get_property(space, "valueOf")?;
            if interp.is_callable(&value_of) {
                let result = interp.call_value(value_of, space.clone(), Vec::new())?;
                return space_string(interp, &result);
            }
            Ok(String::new())
        }
        _ => Ok(String::new()),
    }
}

struct StringifyState {
    replacer_fn: Option<JsValue>,
    replacer_array: Option<Vec<String>>,
    indent: String,
    gap: Vec<char>,
    /// Identity stack of objects currently being serialised,
    /// for cycle detection.
    active: Vec<usize>,
}

impl StringifyState {
    fn serialize(
        &mut self,
        interp: &mut Interpreter,
        holder: &JsValue,
        key: &str,
        value: &JsValue,
    ) -> Result<Option<String>, FlowError> {
        let mut current = value.clone();
        // toJSON, then the replacer function.
        if current.is_object() {
            let to_json = interp.get_property(&current, "toJSON")?;
            if interp.is_callable(&to_json) {
                current = interp.call_value(
                    to_json,
                    current.clone(),
                    vec![JsValue::String(key.to_string())],
                )?;
            }
        }
        if let Some(replacer_fn) = &self.replacer_fn {
            current = interp.call_value(
                replacer_fn.clone(),
                holder.clone(),
                vec![JsValue::String(key.to_string()), current],
            )?;
        }
        match &current {
            JsValue::Undefined | JsValue::Function(_) | JsValue::Symbol(_) => Ok(None),
            JsValue::Null => Ok(Some("null".to_string())),
            JsValue::Bool(b) => Ok(Some(b.to_string())),
            JsValue::Number(n) => {
                if n.is_finite() {
                    Ok(Some(n.to_string()))
                } else {
                    Ok(Some("null".to_string()))
                }
            }
            JsValue::BigInt => Err(type_error("Do not know how to serialize a BigInt")),
            JsValue::String(s) => Ok(Some(escape_string(s))),
            JsValue::Object(obj) => {
                let obj = obj.clone();
                let id = obj.identity_id();
                if self.active.contains(&id) {
                    return Err(type_error("Converting circular structure to JSON"));
                }
                self.active.push(id);
                self.gap.extend(self.indent.chars());
                let result = if interp.is_array_value(&current) {
                    self.serialize_array(interp, &current)
                } else {
                    self.serialize_object(interp, &current)
                };
                self.active.pop();
                let new_len = self.gap.len() - self.indent.chars().count();
                self.gap.truncate(new_len);
                result
            }
        }
    }

    fn serialize_array(
        &mut self,
        interp: &mut Interpreter,
        value: &JsValue,
    ) -> Result<Option<String>, FlowError> {
        let length_value = interp.get_property(value, "length")?;
        let length_number = interp.to_number_value(&length_value)?;
        let len = if length_number.is_finite() && length_number > 0.0 {
            length_number.trunc() as usize
        } else {
            0
        };
        if len == 0 {
            return Ok(Some("[]".to_string()));
        }
        let mut parts: Vec<String> = Vec::new();
        for index in 0..len {
            let item = interp.get_property(value, &index.to_string())?;
            let serialized = self.serialize(interp, value, &index.to_string(), &item)?;
            parts.push(serialized.unwrap_or_else(|| "null".to_string()));
        }
        if self.indent.is_empty() {
            Ok(Some(format!("[{}]", parts.join(","))))
        } else {
            let inner_gap: String = self.gap.iter().collect();
            let outer_gap: String = self.gap
                [..self.gap.len().saturating_sub(self.indent.chars().count())]
                .iter()
                .collect();
            let joined = parts
                .iter()
                .map(|p| format!("\n{inner_gap}{p}"))
                .collect::<Vec<_>>()
                .join(",");
            Ok(Some(format!("[{joined}\n{outer_gap}]")))
        }
    }

    fn serialize_object(
        &mut self,
        interp: &mut Interpreter,
        value: &JsValue,
    ) -> Result<Option<String>, FlowError> {
        let keys: Vec<String> = match &self.replacer_array {
            Some(allow) => allow.clone(),
            None => interp.enumerable_own_keys(value)?,
        };
        let mut parts: Vec<String> = Vec::new();
        for key in keys {
            let item = interp.get_property(value, &key)?;
            if let Some(serialized) = self.serialize(interp, value, &key, &item)? {
                if self.indent.is_empty() {
                    parts.push(format!("{}:{}", escape_string(&key), serialized));
                } else {
                    parts.push(format!("{}: {}", escape_string(&key), serialized));
                }
            }
        }
        if parts.is_empty() {
            return Ok(Some("{}".to_string()));
        }
        if self.indent.is_empty() {
            Ok(Some(format!("{{{}}}", parts.join(","))))
        } else {
            let inner_gap: String = self.gap.iter().collect();
            let outer_gap: String = self.gap
                [..self.gap.len().saturating_sub(self.indent.chars().count())]
                .iter()
                .collect();
            let joined = parts
                .iter()
                .map(|p| format!("\n{inner_gap}{p}"))
                .collect::<Vec<_>>()
                .join(",");
            Ok(Some(format!("{{{joined}\n{outer_gap}}}")))
        }
    }
}

fn escape_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

struct JsonParser {
    chars: Vec<char>,
    pos: usize,
}

impl JsonParser {
    fn parse(text: &str) -> Result<JsValue, FlowError> {
        let mut parser = JsonParser {
            chars: text.chars().collect(),
            pos: 0,
        };
        parser.skip_ws();
        let value = parser.parse_value(0)?;
        parser.skip_ws();
        if parser.pos != parser.chars.len() {
            return Err(syntax_error(format!(
                "trailing characters at position {}",
                parser.pos
            )));
        }
        Ok(value)
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, ch: char) -> Result<(), FlowError> {
        if self.peek() == Some(ch) {
            self.pos += 1;
            Ok(())
        } else {
            Err(syntax_error(format!(
                "expected '{ch}' at position {}",
                self.pos
            )))
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsValue, FlowError> {
        if depth > 512 {
            return Err(syntax_error("JSON nesting too deep"));
        }
        match self.peek() {
            Some('{') => {
                self.pos += 1;
                let obj = JsObject::new("Object");
                self.skip_ws();
                if self.peek() == Some('}') {
                    self.pos += 1;
                    return Ok(JsValue::Object(obj));
                }
                loop {
                    self.skip_ws();
                    let key = self.parse_string()?;
                    self.skip_ws();
                    self.expect(':')?;
                    self.skip_ws();
                    let value = self.parse_value(depth + 1)?;
                    obj.set(key, value);
                    self.skip_ws();
                    match self.peek() {
                        Some(',') => {
                            self.pos += 1;
                        }
                        Some('}') => {
                            self.pos += 1;
                            break;
                        }
                        _ => {
                            return Err(syntax_error(format!(
                                "expected ',' or '}}' at position {}",
                                self.pos
                            )))
                        }
                    }
                }
                Ok(JsValue::Object(obj))
            }
            Some('[') => {
                self.pos += 1;
                let mut items: Vec<JsValue> = Vec::new();
                self.skip_ws();
                if self.peek() == Some(']') {
                    self.pos += 1;
                    return Ok(make_json_array(items));
                }
                loop {
                    self.skip_ws();
                    let value = self.parse_value(depth + 1)?;
                    items.push(value);
                    self.skip_ws();
                    match self.peek() {
                        Some(',') => {
                            self.pos += 1;
                        }
                        Some(']') => {
                            self.pos += 1;
                            break;
                        }
                        _ => {
                            return Err(syntax_error(format!(
                                "expected ',' or ']' at position {}",
                                self.pos
                            )))
                        }
                    }
                }
                Ok(make_json_array(items))
            }
            Some('"') => Ok(JsValue::String(self.parse_string()?)),
            Some('t') => {
                self.parse_literal("true")?;
                Ok(JsValue::Bool(true))
            }
            Some('f') => {
                self.parse_literal("false")?;
                Ok(JsValue::Bool(false))
            }
            Some('n') => {
                self.parse_literal("null")?;
                Ok(JsValue::Null)
            }
            Some(ch) if ch == '-' || ch.is_ascii_digit() => self.parse_number(),
            other => Err(syntax_error(format!(
                "unexpected token {other:?} at position {}",
                self.pos
            ))),
        }
    }

    fn parse_literal(&mut self, literal: &str) -> Result<(), FlowError> {
        for expected in literal.chars() {
            if self.peek() != Some(expected) {
                return Err(syntax_error("invalid literal"));
            }
            self.pos += 1;
        }
        Ok(())
    }

    fn parse_string(&mut self) -> Result<String, FlowError> {
        self.expect('"')?;
        let mut units: Vec<u16> = Vec::new();
        loop {
            match self.peek() {
                None => return Err(syntax_error("unterminated string")),
                Some('"') => {
                    self.pos += 1;
                    break;
                }
                Some('\\') => {
                    self.pos += 1;
                    let esc = self
                        .peek()
                        .ok_or_else(|| syntax_error("unterminated escape"))?;
                    self.pos += 1;
                    match esc {
                        '"' => units.push('"' as u16),
                        '\\' => units.push('\\' as u16),
                        '/' => units.push('/' as u16),
                        'b' => units.push(8),
                        'f' => units.push(12),
                        'n' => units.push('\n' as u16),
                        'r' => units.push('\r' as u16),
                        't' => units.push('\t' as u16),
                        'u' => {
                            let unit = self.parse_hex4()?;
                            units.push(unit);
                        }
                        _ => return Err(syntax_error("invalid escape")),
                    }
                }
                Some(ch) => {
                    if (ch as u32) < 0x20 {
                        return Err(syntax_error("control character in string"));
                    }
                    let mut buf = [0u16; 2];
                    for unit in ch.encode_utf16(&mut buf) {
                        units.push(*unit);
                    }
                    self.pos += 1;
                }
            }
        }
        Ok(char::decode_utf16(units)
            .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect())
    }

    fn parse_hex4(&mut self) -> Result<u16, FlowError> {
        let mut value: u16 = 0;
        for _ in 0..4 {
            let ch = self
                .peek()
                .ok_or_else(|| syntax_error("unterminated unicode escape"))?;
            let digit = ch
                .to_digit(16)
                .ok_or_else(|| syntax_error("invalid unicode escape"))?;
            value = value * 16 + digit as u16;
            self.pos += 1;
        }
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<JsValue, FlowError> {
        let start = self.pos;
        if self.peek() == Some('-') {
            self.pos += 1;
        }
        // Integer part: 0 or [1-9][0-9]*
        match self.peek() {
            Some('0') => {
                self.pos += 1;
            }
            Some(ch) if ch.is_ascii_digit() => {
                while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                    self.pos += 1;
                }
            }
            _ => return Err(syntax_error("invalid number")),
        }
        if self.peek() == Some('.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                return Err(syntax_error("invalid number fraction"));
            }
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some('+' | '-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                return Err(syntax_error("invalid number exponent"));
            }
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        let text: String = self.chars[start..self.pos].iter().collect();
        text.parse::<f64>()
            .map(JsValue::Number)
            .map_err(|_| syntax_error("invalid number"))
    }
}

fn make_json_array(items: Vec<JsValue>) -> JsValue {
    let obj = JsObject::new("Array");
    let len = items.len();
    for (index, item) in items.into_iter().enumerate() {
        obj.set(index.to_string(), item);
    }
    obj.define_descriptor(
        "length",
        crate::value::object::PropDesc::data_attrs(JsValue::Number(len as f64), true, false, true),
    );
    JsValue::Object(obj)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_and_stringify_round_trip() {
        let result = crate::vortex_eval(
            "var o = JSON.parse('{\"a\": [1, 2.5, true, null]}'); \
             o.a[1] + ':' + JSON.stringify(o)",
        )
        .expect("json round trip");
        assert_eq!(
            result,
            JsValue::String("2.5:{\"a\":[1,2.5,true,null]}".to_string())
        );
    }

    #[test]
    fn test_stringify_skips_and_indents() {
        let result = crate::vortex_eval(
            "JSON.stringify({ f: function () {}, u: undefined, n: 1 }, null, 2)",
        )
        .expect("json stringify indent");
        assert_eq!(result, JsValue::String("{\n  \"n\": 1\n}".to_string()));
    }

    #[test]
    fn test_parse_error_kind() {
        let result = crate::vortex_eval("JSON.parse('[1,') ");
        assert!(matches!(result, Err(VortexError::SyntaxError(_))));
    }
}
