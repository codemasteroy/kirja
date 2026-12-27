//! Checks the arguments of a tool call against the names and types in the tool's input schema.
//!
//! The tools read an optional argument with `as_i64`, `as_bool` or `as_str`, which can't tell a
//! value of the wrong type from a missing one, and they don't notice a misspelled name. Without
//! this check they would use the default and not tell the caller.

use anyhow::{anyhow, bail, Result};
use serde_json::Value;

const MAX_NAME_CHARS: usize = 60;

/// Returns `args` with every value in the type that `schema` gives it. A whole number or a boolean
/// sent as text is converted. `null` means that the argument was left out. Any other value of a
/// wrong type is an error that names the argument, and so is a name that is not in the schema.
pub(crate) fn check_args(schema: &Value, args: &Value) -> Result<Value> {
    if args.is_null() {
        return Ok(Value::Object(serde_json::Map::new()));
    }
    check(schema, args, "")
}

fn check(schema: &Value, value: &Value, path: &str) -> Result<Value> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    // Only the type of a wrong value is told: the value itself can be a whole file.
    let wrong = |expected: &str| {
        let name = if path.is_empty() { "arguments" } else { path };
        anyhow!("'{name}' must be {expected}, not {}", describe(value))
    };
    match schema["type"].as_str() {
        Some("integer") => {
            let number = match value {
                Value::String(text) => text.trim().parse().ok(),
                other => other.as_i64(),
            }
            .ok_or_else(|| wrong("a whole number"))?;
            if let Some(min) = schema["minimum"].as_i64().filter(|min| number < *min) {
                bail!("'{path}' must be at least {min} (got {number})");
            }
            Ok(number.into())
        }
        Some("boolean") => match value {
            Value::Bool(_) => Ok(value.clone()),
            Value::String(text) if text.trim().eq_ignore_ascii_case("true") => Ok(true.into()),
            Value::String(text) if text.trim().eq_ignore_ascii_case("false") => Ok(false.into()),
            _ => Err(wrong("true or false")),
        },
        // A JSON number is not converted: an amount or a rate may already have been rounded.
        Some("string") if !value.is_string() => {
            Err(wrong("text in quotes, also when it is a number"))
        }
        Some("array") => value
            .as_array()
            .ok_or_else(|| wrong("a list"))?
            .iter()
            .enumerate()
            .map(|(n, item)| check(&schema["items"], item, &format!("{path}[{n}]")))
            .collect::<Result<Vec<_>>>()
            .map(Value::Array),
        Some("object") => {
            let fields = value.as_object().ok_or_else(|| wrong("an object"))?;
            let mut checked = serde_json::Map::new();
            for (key, field) in fields {
                let Some(schema) = schema["properties"].get(key) else {
                    return Err(unknown_name(schema, key, path));
                };
                let path = match path {
                    "" => key.clone(),
                    _ => format!("{path}.{key}"),
                };
                checked.insert(key.clone(), check(schema, field, &path)?);
            }
            Ok(Value::Object(checked))
        }
        _ => Ok(value.clone()),
    }
}

/// The error lists the right names, so that the caller can correct the call without a guess.
fn unknown_name(schema: &Value, key: &str, path: &str) -> anyhow::Error {
    // The name comes from the caller, and can be of any length.
    let mut name: String = key.chars().take(MAX_NAME_CHARS).collect();
    if name.len() < key.len() {
        name.push('…');
    }
    let place = if path.is_empty() {
        String::new()
    } else {
        format!(" in '{path}'")
    };
    let known: Vec<&str> = schema["properties"]
        .as_object()
        .map(|names| names.keys().map(String::as_str).collect())
        .unwrap_or_default();
    let known = if known.is_empty() {
        "it takes none".to_string()
    } else {
        format!("known arguments: {}", known.join(", "))
    };
    anyhow!("unknown argument {name:?}{place}; {known}")
}

fn describe(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(n) if n.is_f64() => "a decimal number",
        Value::Number(_) => "a number",
        Value::String(_) => "this text",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}
