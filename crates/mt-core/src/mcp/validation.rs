//! MCP 参数使用的 JSON Schema 子集校验。目录只使用这里支持的关键字。

use serde_json::{Value, json};

use super::bad_args;
use crate::error::AppError;

fn problem(path: &str, message: impl std::fmt::Display) -> AppError {
    bad_args(format!("{path}：{message}")).with_details(json!({
        "reason": "bad_arguments", "field": path
    }))
}

fn matches_type(value: &Value, ty: &str) -> bool {
    match ty {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => false,
    }
}

fn validate(
    schema: &Value,
    value: &Value,
    path: &str,
    skip_record_items: bool,
) -> Result<(), AppError> {
    if let Some(ty) = schema.get("type") {
        let matches = match ty {
            Value::String(t) => matches_type(value, t),
            Value::Array(types) => types
                .iter()
                .any(|t| t.as_str().is_some_and(|t| matches_type(value, t))),
            _ => false,
        };
        if !matches {
            return Err(problem(path, format!("类型应为 {ty}")));
        }
    }
    if let Some(choices) = schema.get("enum").and_then(Value::as_array)
        && !choices.contains(value)
    {
        return Err(problem(path, format!("可选值为 {}", json!(choices))));
    }
    if let Some(n) = value.as_u64()
        && (schema
            .get("minimum")
            .and_then(Value::as_u64)
            .is_some_and(|min| n < min)
            || schema
                .get("maximum")
                .and_then(Value::as_u64)
                .is_some_and(|max| n > max))
    {
        return Err(problem(path, "数值超出允许范围"));
    }
    if let Some(obj) = value.as_object() {
        let props = schema.get("properties");
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for key in required.iter().filter_map(Value::as_str) {
                if !obj.contains_key(key) {
                    return Err(problem(&format!("{path}.{key}"), "必填"));
                }
            }
        }
        for (key, val) in obj {
            let child = props.and_then(|p| p.get(key));
            if let Some(child) = child {
                validate(child, val, &format!("{path}.{key}"), skip_record_items)?;
            } else if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
                return Err(problem(&format!("{path}.{key}"), "未知参数"));
            }
        }
    }
    if let Some(items) = value.as_array() {
        let len = items.len() as u64;
        if schema
            .get("minItems")
            .and_then(Value::as_u64)
            .is_some_and(|min| len < min)
            || schema
                .get("maxItems")
                .and_then(Value::as_u64)
                .is_some_and(|max| len > max)
        {
            return Err(problem(path, "数组长度超出允许范围"));
        }
        if !(skip_record_items && path == "arguments.records")
            && let Some(item_schema) = schema.get("items")
        {
            for (i, item) in items.iter().enumerate() {
                validate(item_schema, item, &format!("{path}[{i}]"), false)?;
            }
        }
    }
    Ok(())
}

pub(super) fn arguments(list: &Value, name: &str, args: Option<&Value>) -> Result<(), AppError> {
    let schema = list
        .as_array()
        .and_then(|tools| tools.iter().find(|t| t["name"] == name))
        .and_then(|t| t.get("inputSchema"))
        .ok_or_else(|| problem("arguments", "没有这个工具"))?;
    let empty = json!({});
    validate(
        schema,
        args.unwrap_or(&empty),
        "arguments",
        matches!(name, "createRecords" | "updateRecords"),
    )
}

pub(super) fn update_item(item: &Value) -> Result<(), AppError> {
    let schema = super::tools_ref()
        .as_array()
        .and_then(|tools| tools.iter().find(|t| t["name"] == "updateRecords"))
        .and_then(|t| t.pointer("/inputSchema/properties/records/items"))
        .expect("更新记录的条目 schema");
    validate(schema, item, "record", false)
}
