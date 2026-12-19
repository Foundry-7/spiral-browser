//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! JSON Schema *subset* validator for tool inputs. Supported
//! keywords: `type` (object/array/string/number/integer/boolean/
//! null), `enum`, `const`, `required`, `properties`,
//! `additionalProperties` (boolean or schema), `items`,
//! `minItems`, `maxItems`, `minLength`, `maxLength` (Unicode
//! scalar count), `minimum`, `maximum`, `minProperties`,
//! `maxProperties`. Unknown keywords are ignored (subset
//! semantics, recorded here so nobody mistakes this for a full
//! validator); a boolean schema `true` accepts anything and
//! `false` accepts nothing.

use serde_json::Value;
use thiserror::Error;

/// A schema violation, with the JSON path of the offending value
/// (`$` root, `.key` / `[i]` descent).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{path}: {message}")]
pub struct SchemaError {
    pub path: String,
    pub message: String,
}

impl SchemaError {
    fn at(path: &str, message: impl Into<String>) -> Self {
        Self {
            path: path.to_string(),
            message: message.into(),
        }
    }
}

/// Validate `instance` against `schema`. Keyword semantics are
/// the documented subset in the module docs; anything outside
/// the subset is ignored rather than rejected, and type errors
/// are always reported.
pub fn validate(instance: &Value, schema: &Value) -> Result<(), SchemaError> {
    validate_at(instance, schema, "$")
}

fn validate_at(instance: &Value, schema: &Value, path: &str) -> Result<(), SchemaError> {
    match schema {
        Value::Bool(true) => Ok(()),
        Value::Bool(false) => Err(SchemaError::at(path, "value not allowed by schema")),
        Value::Object(schema) => {
            if let Some(want) = schema.get("type").and_then(Value::as_str) {
                check_type(instance, want, path)?;
            }
            if let Some(allowed) = schema.get("enum").and_then(Value::as_array) {
                if !allowed.iter().any(|candidate| candidate == instance) {
                    return Err(SchemaError::at(path, "value is not one of the enum values"));
                }
            }
            if let Some(expected) = schema.get("const") {
                if expected != instance {
                    return Err(SchemaError::at(path, "value does not equal const"));
                }
            }
            match instance {
                Value::Object(map) => validate_object(map, schema, path),
                Value::Array(items) => validate_array(items, schema, path),
                Value::String(text) => validate_string(text, schema, path),
                Value::Number(num) => validate_number(num, schema, path),
                _ => Ok(()),
            }
        }
        _ => Err(SchemaError::at(path, "schema is not an object or boolean")),
    }
}

fn check_type(instance: &Value, want: &str, path: &str) -> Result<(), SchemaError> {
    let ok = match want {
        "object" => instance.is_object(),
        "array" => instance.is_array(),
        "string" => instance.is_string(),
        "number" => instance.is_number(),
        "integer" => match instance {
            Value::Number(num) => {
                num.is_i64() || num.is_u64() || num.as_f64().is_some_and(|f| f.fract() == 0.0)
            }
            _ => false,
        },
        "boolean" => instance.is_boolean(),
        "null" => instance.is_null(),
        other => {
            return Err(SchemaError::at(
                path,
                format!("unsupported type keyword value {other:?}"),
            ));
        }
    };
    if ok {
        Ok(())
    } else {
        Err(SchemaError::at(
            path,
            format!("expected {want}, found {}", json_kind(instance)),
        ))
    }
}

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn validate_object(
    map: &serde_json::Map<String, Value>,
    schema: &serde_json::Map<String, Value>,
    path: &str,
) -> Result<(), SchemaError> {
    if let Some(min) = schema.get("minProperties").and_then(Value::as_u64) {
        if (map.len() as u64) < min {
            return Err(SchemaError::at(
                path,
                format!("object has fewer than {min} properties"),
            ));
        }
    }
    if let Some(max) = schema.get("maxProperties").and_then(Value::as_u64) {
        if (map.len() as u64) > max {
            return Err(SchemaError::at(
                path,
                format!("object has more than {max} properties"),
            ));
        }
    }
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for key in required.iter().filter_map(Value::as_str) {
            if !map.contains_key(key) {
                return Err(SchemaError::at(
                    path,
                    format!("missing required property {key:?}"),
                ));
            }
        }
    }
    let properties = schema.get("properties").and_then(Value::as_object);
    let additional = schema.get("additionalProperties");
    for (key, value) in map {
        let child = format!("{path}.{key}");
        match properties.and_then(|props| props.get(key)) {
            Some(subschema) => validate_at(value, subschema, &child)?,
            None => match additional {
                Some(Value::Bool(true)) | None => {}
                Some(Value::Bool(false)) => {
                    return Err(SchemaError::at(&child, "additional property not allowed"));
                }
                Some(subschema) => validate_at(value, subschema, &child)?,
            },
        }
    }
    Ok(())
}

fn validate_array(
    items: &[Value],
    schema: &serde_json::Map<String, Value>,
    path: &str,
) -> Result<(), SchemaError> {
    if let Some(min) = schema.get("minItems").and_then(Value::as_u64) {
        if (items.len() as u64) < min {
            return Err(SchemaError::at(
                path,
                format!("array has fewer than {min} items"),
            ));
        }
    }
    if let Some(max) = schema.get("maxItems").and_then(Value::as_u64) {
        if (items.len() as u64) > max {
            return Err(SchemaError::at(
                path,
                format!("array has more than {max} items"),
            ));
        }
    }
    if let Some(subschema) = schema.get("items") {
        for (index, item) in items.iter().enumerate() {
            validate_at(item, subschema, &format!("{path}[{index}]"))?;
        }
    }
    Ok(())
}

fn validate_string(
    text: &str,
    schema: &serde_json::Map<String, Value>,
    path: &str,
) -> Result<(), SchemaError> {
    let len = text.chars().count() as u64;
    if let Some(min) = schema.get("minLength").and_then(Value::as_u64) {
        if len < min {
            return Err(SchemaError::at(
                path,
                format!("string is shorter than {min} characters"),
            ));
        }
    }
    if let Some(max) = schema.get("maxLength").and_then(Value::as_u64) {
        if len > max {
            return Err(SchemaError::at(
                path,
                format!("string is longer than {max} characters"),
            ));
        }
    }
    Ok(())
}

fn validate_number(
    num: &serde_json::Number,
    schema: &serde_json::Map<String, Value>,
    path: &str,
) -> Result<(), SchemaError> {
    let Some(value) = num.as_f64() else {
        return Ok(());
    };
    if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
        if value < min {
            return Err(SchemaError::at(
                path,
                format!("number is below minimum {min}"),
            ));
        }
    }
    if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
        if value > max {
            return Err(SchemaError::at(
                path,
                format!("number is above maximum {max}"),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_conforming_object() {
        let schema = json!({
            "type": "object",
            "required": ["url"],
            "properties": {
                "url": {"type": "string", "minLength": 1},
                "wait_ms": {"type": "integer", "minimum": 0, "maximum": 30000}
            },
            "additionalProperties": false
        });
        assert!(validate(
            &json!({"url": "https://example.org", "wait_ms": 250}),
            &schema
        )
        .is_ok());
        assert!(validate(
            &json!({"url": "https://example.org", "wait_ms": 1.5}),
            &schema
        )
        .is_err());
        assert!(validate(&json!({"wait_ms": 1}), &schema).is_err());
        assert!(validate(&json!({"url": "x", "surprise": true}), &schema).is_err());
        assert!(validate(&json!({"url": "x", "wait_ms": 30001}), &schema).is_err());
    }

    #[test]
    fn enum_const_and_nested_paths() {
        let schema = json!({
            "type": "object",
            "properties": {
                "mode": {"enum": ["fast", "careful"]},
                "steps": {"type": "array", "items": {"type": "integer"}, "minItems": 1}
            }
        });
        assert!(validate(&json!({"mode": "careful", "steps": [1, 2]}), &schema).is_ok());
        let err = validate(&json!({"steps": [1, "two"]}), &schema).expect_err("type error deep");
        assert_eq!(err.path, "$.steps[1]");
        let err = validate(&json!({"mode": "reckless"}), &schema).expect_err("enum");
        assert_eq!(err.path, "$.mode");
        assert!(validate(&json!("v1"), &json!({"const": "v1"})).is_ok());
        assert!(validate(&json!("v2"), &json!({"const": "v1"})).is_err());
    }

    #[test]
    fn boolean_and_additional_property_schemas() {
        assert!(validate(&json!(42), &json!(true)).is_ok());
        assert!(validate(&json!(42), &json!(false)).is_err());
        let schema = json!({
            "type": "object",
            "properties": {"a": {"type": "integer"}},
            "additionalProperties": {"type": "string"}
        });
        assert!(validate(&json!({"a": 1, "b": "ok"}), &schema).is_ok());
        assert!(validate(&json!({"a": 1, "b": 2}), &schema).is_err());
        assert!(validate(
            &json!("toolong"),
            &json!({"type": "string", "maxLength": 3})
        )
        .is_err());
    }
}
