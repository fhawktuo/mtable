//! 入站 Webhook（T3，合同 docs/API-M12.md）：触发器 `webhook_received` 的输入字段定义、
//! 收件时的正文校验、签名输入的拼法。零 IO：凭据的生成与比对、限流、落库都在 mt-api / mt-db。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::AppError;

/// 一次入站请求的体积上限（原始字节）。
pub const MAX_HOOK_BODY_BYTES: usize = 64 * 1024;
/// 签名时间戳与服务器时间允许的偏差（秒）。超过就当过期签名。
pub const HOOK_TIMESTAMP_WINDOW_SECS: i64 = 300;
/// 最多声明多少个输入字段。
pub const MAX_HOOK_FIELDS: usize = 32;
/// 事件号的长度上限（字符）。
pub const MAX_HOOK_EVENT_ID_CHARS: usize = 200;
/// 字符串字段不填 maxLength 时的默认上限（字符）。
pub const DEFAULT_HOOK_STRING_CHARS: u32 = 1000;
/// 字符串字段 maxLength 的上限。
pub const MAX_HOOK_STRING_CHARS: u32 = 10_000;
/// 收件去重记录默认保留天数：要盖过发送端的 重试窗口。
pub const DEFAULT_HOOK_RETENTION_DAYS: u16 = 7;
pub const MAX_HOOK_RETENTION_DAYS: u16 = 90;
/// 端点凭据（Bearer 模式）的前缀。与个人令牌 `mt_` 不同，身份中间件不会把它当登录态去查库。
pub const HOOK_TOKEN_PREFIX: &str = "mthk_";

/// 入站字段名：与步骤 key 同一套规则，保证能直接放进 `{{trigger.body.<name>}}`。
pub fn field_name_ok(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    name.len() <= 32
        && first.is_ascii_lowercase()
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// 入站字段的值类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookFieldType {
    String,
    Number,
    Boolean,
}

impl HookFieldType {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "string" => Some(Self::String),
            "number" => Some(Self::Number),
            "boolean" => Some(Self::Boolean),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Number => "number",
            Self::Boolean => "boolean",
        }
    }
}

/// 触发器声明的一个输入字段：名字、类型、是否必填、字符串长度上限。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HookField {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: HookFieldType,
    #[serde(default)]
    pub required: bool,
    /// 只对 string 有意义；None = 默认上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_length: Option<u32>,
}

impl HookField {
    pub fn max_chars(&self) -> u32 {
        self.max_length.unwrap_or(DEFAULT_HOOK_STRING_CHARS)
    }
}

/// 解析 trigger.config.fields：名字合法且不重复、必填至少一个、类型只能是三种。
pub fn parse_fields(raw: Option<&Value>, path: &str) -> Result<Vec<HookField>, AppError> {
    let Some(raw) = raw else {
        return Err(bad(path, "至少声明一个输入字段"));
    };
    let items = raw
        .as_array()
        .ok_or_else(|| bad(path, "输入字段须是列表"))?;
    if items.is_empty() || items.len() > MAX_HOOK_FIELDS {
        return Err(bad(path, format!("输入字段要 1–{MAX_HOOK_FIELDS} 个")));
    }
    let mut out: Vec<HookField> = Vec::with_capacity(items.len());
    for (i, v) in items.iter().enumerate() {
        let ip = format!("{path}[{i}]");
        let mut f: HookField =
            serde_json::from_value(v.clone()).map_err(|_| bad(ip.clone(), "输入字段格式不正确"))?;
        if !field_name_ok(&f.name) {
            return Err(bad(
                format!("{ip}.name"),
                "字段名只能是小写字母、数字、下划线，以字母开头，最长 32",
            ));
        }
        if out.iter().any(|o| o.name == f.name) {
            return Err(bad(format!("{ip}.name"), "字段名重复"));
        }
        if f.max_length
            .is_some_and(|n| n == 0 || n > MAX_HOOK_STRING_CHARS)
        {
            return Err(bad(
                format!("{ip}.maxLength"),
                format!("长度上限要在 1–{MAX_HOOK_STRING_CHARS} 之间"),
            ));
        }
        if f.ty != HookFieldType::String {
            f.max_length = None;
        }
        out.push(f);
    }
    if !out.iter().any(|f| f.required) {
        return Err(bad(path, "至少一个字段必填"));
    }
    Ok(out)
}

/// 收到的正文里，事件号的键。
pub const EVENT_ID_KEY: &str = "eventId";

/// 事件号：非空、不超长、不含控制字符。
pub fn event_id_ok(id: &str) -> bool {
    !id.trim().is_empty()
        && id.chars().count() <= MAX_HOOK_EVENT_ID_CHARS
        && !id.chars().any(char::is_control)
}

fn bad(field: impl AsRef<str>, reason: impl std::fmt::Display) -> AppError {
    crate::field::invalid(field.as_ref(), reason)
}

fn value_matches(f: &HookField, v: &Value) -> bool {
    match f.ty {
        HookFieldType::String => v
            .as_str()
            .is_some_and(|s| s.chars().count() <= f.max_chars() as usize),
        HookFieldType::Number => v.as_f64().is_some_and(f64::is_finite),
        HookFieldType::Boolean => v.is_boolean(),
    }
}

fn type_reason(f: &HookField, v: &Value) -> String {
    match f.ty {
        HookFieldType::String if v.is_string() => format!("超过 {} 个字的上限", f.max_chars()),
        HookFieldType::String => "要的是字符串".into(),
        HookFieldType::Number => "要的是数字".into(),
        HookFieldType::Boolean => "要的是布尔值".into(),
    }
}

/// 按声明校验一份正文（去掉事件号之后的部分），返回只含声明字段的「最小输入」。
/// 未声明的键、类型不符的值、缺的必填字段都拒；可选字段缺了就不放进最小输入。
pub fn minimal_input(
    fields: &[HookField],
    body: &Map<String, Value>,
) -> Result<Map<String, Value>, AppError> {
    for key in body.keys() {
        if !fields.iter().any(|f| &f.name == key) {
            return Err(bad(format!("body.{key}"), "没有声明的字段"));
        }
    }
    let mut out = Map::new();
    for f in fields {
        match body.get(&f.name) {
            Some(v) if value_matches(f, v) => {
                out.insert(f.name.clone(), v.clone());
            }
            Some(v) => return Err(bad(format!("body.{}", f.name), type_reason(f, v))),
            None if f.required => {
                return Err(bad(format!("body.{}", f.name), "必填字段没有填"));
            }
            None => {}
        }
    }
    Ok(out)
}

/// 草稿样例只用来校验映射：必须与声明一致（必填、类型、长度），事件号可省略。
pub fn validate_sample(fields: &[HookField], sample: &Value, path: &str) -> Result<(), AppError> {
    let Some(obj) = sample.as_object() else {
        return Err(bad(path, "样例须是对象"));
    };
    let body: Map<String, Value> = obj
        .iter()
        .filter(|(k, _)| k.as_str() != EVENT_ID_KEY)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    minimal_input(fields, &body).map_err(|e| {
        let field = e
            .details
            .as_ref()
            .and_then(|d| d.get("field").and_then(Value::as_str))
            .map(|f| f.trim_start_matches("body."))
            .unwrap_or_default();
        bad(format!("{path}.{field}"), e.message)
    })?;
    Ok(())
}

/// 声明字段的全集（给模板校验：`trigger.body.<name>` 只能引用这些）。
pub fn declared_names(fields: &[HookField]) -> HashSet<String> {
    fields.iter().map(|f| f.name.clone()).collect()
}

/// 签名输入：时间戳、换行、事件号、换行、原始请求字节。
pub fn signature_input(timestamp: &str, event_id: &str, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(timestamp.len() + event_id.len() + body.len() + 2);
    out.extend_from_slice(timestamp.as_bytes());
    out.push(b'\n');
    out.extend_from_slice(event_id.as_bytes());
    out.push(b'\n');
    out.extend_from_slice(body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    fn fields() -> Vec<HookField> {
        parse_fields(
            Some(&serde_json::json!([
                { "name": "amount", "type": "number", "required": true },
                { "name": "memo", "type": "string", "maxLength": 20 }
            ])),
            "trigger.config.fields",
        )
        .unwrap()
    }

    #[test]
    fn t3_field_names_follow_step_key_rules() {
        assert!(field_name_ok("amount") && field_name_ok("memo_2"));
        assert!(!field_name_ok("Amount") && !field_name_ok("2x") && !field_name_ok("a.b"));
        assert!(field_name_ok(&"a".repeat(32)) && !field_name_ok(&"a".repeat(33)));
    }

    #[test]
    fn t3_parse_fields_requires_one_required_and_unique_names() {
        let dup = serde_json::json!([{ "name": "a", "type": "string" }, { "name": "a", "type": "number" }]);
        let e = parse_fields(Some(&dup), "trigger.config.fields").unwrap_err();
        assert_eq!(e.code, ErrorCode::ValidationFailed);
        assert!(
            e.details.unwrap()["field"]
                .as_str()
                .unwrap()
                .contains("fields[1].name")
        );
        let none_required = serde_json::json!([{ "name": "a", "type": "string" }]);
        assert!(parse_fields(Some(&none_required), "p").is_err());
        let f = fields();
        assert_eq!(f[1].max_chars(), 20);
        assert!(parse_fields(None, "p").is_err());
    }

    #[test]
    fn t3_minimal_input_rejects_unknown_wrong_type_and_missing() {
        let f = fields();
        let ok = minimal_input(
            &f,
            &serde_json::from_value(serde_json::json!({"amount": 38.5, "memo": "交通"})).unwrap(),
        )
        .unwrap();
        assert_eq!(ok.get("amount").unwrap(), &serde_json::json!(38.5));
        let unknown = minimal_input(
            &f,
            &serde_json::from_value(serde_json::json!({"amount": 1, "status": "已确认"})).unwrap(),
        )
        .unwrap_err();
        assert!(
            unknown.details.unwrap()["field"]
                .as_str()
                .unwrap()
                .contains("body.status")
        );
        let obj = minimal_input(
            &f,
            &serde_json::from_value(serde_json::json!({"amount": {"v": 38.5}})).unwrap(),
        )
        .unwrap_err();
        assert!(
            obj.details.unwrap()["field"]
                .as_str()
                .unwrap()
                .contains("body.amount")
        );
        let missing = minimal_input(&f, &serde_json::Map::new()).unwrap_err();
        assert!(
            missing.details.unwrap()["field"]
                .as_str()
                .unwrap()
                .contains("body.amount")
        );
        let long = minimal_input(
            &f,
            &serde_json::from_value(serde_json::json!({"amount": 1, "memo": "x".repeat(21)}))
                .unwrap(),
        )
        .unwrap_err();
        assert!(
            long.details.unwrap()["field"]
                .as_str()
                .unwrap()
                .contains("body.memo")
        );
    }

    #[test]
    fn t3_signature_input_is_timestamp_newline_event_newline_body() {
        let input = signature_input("1700000000", "evt-1", b"{\"a\":1}");
        assert_eq!(input, b"1700000000\nevt-1\n{\"a\":1}".to_vec());
    }

    #[test]
    fn t3_event_id_rules() {
        assert!(event_id_ok("evt-1"));
        assert!(!event_id_ok("  ") && !event_id_ok("a\nb") && !event_id_ok(&"e".repeat(201)));
    }
}
