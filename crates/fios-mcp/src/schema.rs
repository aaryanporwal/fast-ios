//! The JSON Schema subset the tools use.
//!
//! Input schemas are derived from the argument structs in [`crate::args`]
//! with schemars and then normalized by [`input_schema`] into the exact shape
//! the Swift server listed: `{"type": "object", "properties": {...},
//! "required": [...], "additionalProperties": false}`, each property a plain
//! `{"type": ..., "description": ...}`. Output schemas are written by hand with
//! the builders below, as in Swift's `Schema` enum.
//!
//! [`validate`] checks tool arguments against an input schema before they are
//! decoded, with the same messages Swift's `SchemaCheck` gave
//! (`arguments.simulator is required.`).

use fios_core::FiosError;
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde_json::{Map, Value, json};

/// `{"type": "object", "properties": ..., "required": ..., "additionalProperties": false}`.
pub fn object(properties: &[(&str, Value)], required: &[&str]) -> Value {
    let props: Map<String, Value> = properties.iter().map(|(k, v)| ((*k).to_string(), v.clone())).collect();
    json!({
        "type": "object",
        "properties": props,
        "required": required,
        "additionalProperties": false,
    })
}

fn typed(kind: &str, description: Option<&str>) -> Value {
    let mut o = Map::new();
    o.insert("type".into(), Value::from(kind));
    if let Some(d) = description {
        o.insert("description".into(), Value::from(d));
    }
    Value::Object(o)
}

pub fn string() -> Value {
    typed("string", None)
}
pub fn string_d(description: &str) -> Value {
    typed("string", Some(description))
}
pub fn boolean() -> Value {
    typed("boolean", None)
}
pub fn boolean_d(description: &str) -> Value {
    typed("boolean", Some(description))
}
pub fn integer() -> Value {
    typed("integer", None)
}
pub fn integer_d(description: &str) -> Value {
    typed("integer", Some(description))
}
pub fn number() -> Value {
    typed("number", None)
}
pub fn number_d(description: &str) -> Value {
    typed("number", Some(description))
}

/// `{"type": "array", "items": items}`.
pub fn array(items: Value) -> Value {
    json!({"type": "array", "items": items})
}
pub fn array_d(items: Value, description: &str) -> Value {
    json!({"type": "array", "items": items, "description": description})
}

/// `{"type": [kind, "null"]}`.
pub fn nullable(kind: &str) -> Value {
    json!({"type": [kind, "null"]})
}
pub fn nullable_d(kind: &str, description: &str) -> Value {
    json!({"type": [kind, "null"], "description": description})
}

/// An object whose values all match `values`.
pub fn map(values: Value) -> Value {
    json!({"type": "object", "additionalProperties": values})
}

/// `{"type": "array", "items": {"type": "string"}}`.
pub fn strings() -> Value {
    array(string())
}

/// The input schema of an argument struct, in the Swift server's shape.
pub fn input_schema<T: JsonSchema>() -> Value {
    let settings = SchemaSettings::draft2020_12().with(|s| s.inline_subschemas = true);
    let generated = settings.into_generator().into_root_schema_for::<T>();
    normalize_input(generated.to_value())
}

/// Turns schemars output into the plain shape Swift listed.
///
/// schemars adds what Swift never sent: `$schema`, a `title`, `format`
/// (`int64`, `double`), `default` and `minimum` for defaulted or unsigned
/// fields, and `["string", "null"]` for `Option`. Arguments are never null in
/// Swift's schemas, so an optional field is just its type.
pub fn normalize_input(schema: Value) -> Value {
    let Value::Object(mut top) = schema else { return schema };
    let props = match top.remove("properties") {
        Some(Value::Object(p)) => p,
        _ => Map::new(),
    };
    let props: Map<String, Value> = props.into_iter().map(|(k, v)| (k, normalize_property(v))).collect();
    let required = top.remove("required").unwrap_or_else(|| Value::Array(vec![]));
    json!({
        "type": "object",
        "properties": props,
        "required": required,
        "additionalProperties": false,
    })
}

fn normalize_property(v: Value) -> Value {
    let Value::Object(mut o) = v else { return v };
    for key in ["$schema", "title", "format", "default", "minimum", "maximum", "examples"] {
        o.remove(key);
    }
    if let Some(Value::Array(types)) = o.get("type") {
        let non_null: Vec<Value> = types.iter().filter(|t| t.as_str() != Some("null")).cloned().collect();
        let collapsed = if non_null.len() == 1 { non_null[0].clone() } else { Value::Array(non_null) };
        o.insert("type".into(), collapsed);
    }
    if let Some(items) = o.remove("items") {
        o.insert("items".into(), normalize_property(items));
    }
    Value::Object(o)
}

/// Validates a value against the schema subset: `type` (a string or a
/// list), `properties`, `required`, `additionalProperties` (a bool or a
/// schema) and `items`. Messages match Swift's `SchemaCheck`.
pub fn validate(value: &Value, schema: &Value, path: &str) -> Result<(), FiosError> {
    if let Some(types) = schema.get("type") {
        let allowed: Vec<&str> = match types {
            Value::Array(list) => list.iter().filter_map(Value::as_str).collect(),
            Value::String(s) => vec![s.as_str()],
            _ => vec![],
        };
        if !allowed.iter().any(|t| matches(value, t)) {
            return Err(FiosError::invalid(format!("{path} must be {}.", allowed.join(" or "))));
        }
    }
    if let Value::Object(o) = value {
        let empty = Map::new();
        let props = schema.get("properties").and_then(Value::as_object).unwrap_or(&empty);
        if let Some(Value::Array(required)) = schema.get("required") {
            for key in required.iter().filter_map(Value::as_str) {
                if !o.contains_key(key) {
                    return Err(FiosError::invalid(format!("{path}.{key} is required.")));
                }
            }
        }
        let mut keys: Vec<&String> = o.keys().collect();
        keys.sort();
        for key in keys {
            let v = &o[key];
            let child = format!("{path}.{key}");
            if let Some(p) = props.get(key) {
                validate(v, p, &child)?;
                continue;
            }
            match schema.get("additionalProperties") {
                Some(Value::Bool(false)) => {
                    return Err(FiosError::invalid(format!("{child} is not a known field.")));
                }
                Some(extra @ Value::Object(_)) => validate(v, extra, &child)?,
                _ => {}
            }
        }
    }
    if let (Value::Array(a), Some(items)) = (value, schema.get("items")) {
        for (i, v) in a.iter().enumerate() {
            validate(v, items, &format!("{path}[{i}]"))?;
        }
    }
    Ok(())
}

fn matches(value: &Value, kind: &str) -> bool {
    match (kind, value) {
        ("string", Value::String(_))
        | ("boolean", Value::Bool(_))
        | ("number", Value::Number(_))
        | ("array", Value::Array(_))
        | ("object", Value::Object(_))
        | ("null", Value::Null) => true,
        ("integer", Value::Number(n)) => n.is_i64() || n.is_u64(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> Value {
        object(&[("simulator", string()), ("boot", boolean()), ("keep", strings()), ("n", integer())], &["simulator"])
    }

    fn message(r: Result<(), FiosError>) -> String {
        let e = r.unwrap_err();
        assert_eq!(e.code(), "invalid_arguments");
        e.to_string()
    }

    #[test]
    fn required_is_checked_before_types() {
        let m = message(validate(&json!({"boot": "yes"}), &schema(), "arguments"));
        assert_eq!(m, "arguments.simulator is required.");
    }

    #[test]
    fn types_items_and_unknown_fields() {
        let s = schema();
        assert_eq!(
            message(validate(&json!({"simulator": "x", "boot": "yes"}), &s, "arguments")),
            "arguments.boot must be boolean."
        );
        assert_eq!(
            message(validate(&json!({"simulator": "x", "keep": ["a", 1]}), &s, "arguments")),
            "arguments.keep[1] must be string."
        );
        assert_eq!(
            message(validate(&json!({"simulator": "x", "extra": 1}), &s, "arguments")),
            "arguments.extra is not a known field."
        );
        assert_eq!(
            message(validate(&json!({"simulator": "x", "n": 1.5}), &s, "arguments")),
            "arguments.n must be integer."
        );
        assert!(validate(&json!({"simulator": "x", "n": 3, "keep": []}), &s, "arguments").is_ok());
    }

    #[test]
    fn nullable_types_list_every_choice() {
        let s = nullable("string");
        assert!(validate(&Value::Null, &s, "$").is_ok());
        assert_eq!(message(validate(&json!(1), &s, "$")), "$ must be string or null.");
        assert!(validate(&json!(2), &number(), "$").is_ok());
    }
}
