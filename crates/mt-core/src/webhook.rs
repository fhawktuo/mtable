//! 出站 Webhook 的纯逻辑（合同 docs/API-M3.md §3）：配置的校验与归一化、模板渲染、签名、发送结果分类。
//!
//! 落表在 mt-db::webhooks，发送在 mt-worker。这里零 IO。

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr};

use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use sha2::Sha256;
use uuid::Uuid;

use crate::error::{AppError, ErrorCode};
use crate::field::{FieldDef, invalid};
use crate::history::Op;
use crate::record::TableSchema;

pub const DEFAULT_RETRIES: i32 = 3;
pub const MAX_RETRIES: i32 = 5;
pub const MAX_NAME_LEN: usize = 100;
pub const MAX_URL_LEN: usize = 2048;
pub const MAX_TEMPLATE_LEN: usize = 64 * 1024;
pub const MAX_SECRET_LEN: usize = 256;
pub const MAX_HEADERS: usize = 20;
pub const MAX_HEADER_VALUE_LEN: usize = 1000;
/// 投递日志里响应体最多留这么多字符（字节）
pub const MAX_RESPONSE_BODY: usize = 2048;
/// 第 n 次失败后等多久再发（下标 = 已经尝试的次数 - 1）
pub const RETRY_DELAYS_SECS: [i64; 5] = [30, 120, 600, 1800, 7200];
pub const METHODS: [&str; 3] = ["POST", "PUT", "PATCH"];
/// 这几个头由发送方决定，用户设了也不认
const HEADER_NAME_FORBIDDEN: [&str; 3] = ["host", "content-length", "transfer-encoding"];

/// 一个 Webhook（读模型）。密钥只写不读，这里只有 has_secret。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Webhook {
    pub id: Uuid,
    pub table_id: Uuid,
    pub name: String,
    pub ops: Vec<Op>,
    /// 触发字段白名单；None = 任何字段变化都发
    pub field_ids: Option<Vec<Uuid>>,
    pub url: String,
    pub method: String,
    pub headers: BTreeMap<String, String>,
    /// None = 默认载荷
    pub body_template: Option<String>,
    pub has_secret: bool,
    pub retries: i32,
    pub active: bool,
    #[serde(with = "crate::time::ts_ms")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "crate::time::ts_ms")]
    pub updated_at: DateTime<Utc>,
}

/// POST /tables/:id/webhooks 的请求体。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateWebhook {
    pub name: String,
    pub ops: Option<Vec<Op>>,
    pub field_ids: Option<Vec<Uuid>>,
    pub url: String,
    pub method: Option<String>,
    pub headers: Option<BTreeMap<String, String>>,
    pub body_template: Option<String>,
    pub secret: Option<String>,
    pub retries: Option<i32>,
    pub active: Option<bool>,
}

/// PATCH /webhooks/:id 的请求体：传什么改什么。
/// field_ids / body_template 用双层 Option 区分「没传」（不改）与「传 null」（清空）；
/// headers 传 `{}` 清空；secret 传 null = 不改，传空串 = 清掉。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchWebhook {
    pub name: Option<String>,
    pub ops: Option<Vec<Op>>,
    #[serde(default, deserialize_with = "double_option")]
    pub field_ids: Option<Option<Vec<Uuid>>>,
    pub url: Option<String>,
    pub method: Option<String>,
    pub headers: Option<BTreeMap<String, String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub body_template: Option<Option<String>>,
    pub secret: Option<String>,
    pub retries: Option<i32>,
    pub active: Option<bool>,
}

/// PATCH 里的「没传 / 传 null / 传了值」三态。
fn double_option<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let v = Value::deserialize(d)?;
    Ok(match v {
        Value::Null => Some(None),
        v => Some(Some(T::deserialize(v).map_err(serde::de::Error::custom)?)),
    })
}

/// 密钥怎么改。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SecretChange {
    #[default]
    Keep,
    Clear,
    Set(String),
}

/// 校验、归一化之后的可写配置（新建与修改共用）。
/// field_ids 是否属于这张表由 mt-db 落表时再查（这里没有表的结构）。
#[derive(Debug, Clone)]
pub struct WebhookConfig {
    pub name: String,
    pub ops: Vec<Op>,
    pub field_ids: Option<Vec<Uuid>>,
    pub url: String,
    pub method: String,
    pub headers: BTreeMap<String, String>,
    pub body_template: Option<String>,
    pub secret: SecretChange,
    pub retries: i32,
    pub active: bool,
}

impl CreateWebhook {
    pub fn into_config(self, allow_private: bool) -> Result<WebhookConfig, AppError> {
        let ops = self
            .ops
            .unwrap_or_else(|| vec![Op::Insert, Op::Update, Op::Delete]);
        let method = check_method(self.method.as_deref())?;
        let headers = check_headers(self.headers.unwrap_or_default())?;
        let body_template = match self.body_template {
            None => None,
            Some(t) if t.trim().is_empty() => None,
            Some(t) => Some(check_template(t)?),
        };
        Ok(WebhookConfig {
            name: check_name(&self.name)?,
            ops: check_ops(&ops)?,
            field_ids: check_field_ids(self.field_ids)?,
            url: check_url(&self.url, allow_private)?,
            method,
            headers,
            body_template,
            secret: check_secret(self.secret)?,
            retries: check_retries(self.retries)?,
            active: self.active.unwrap_or(true),
        })
    }
}

impl PatchWebhook {
    /// 只停用时不重写旧配置。其它字段（含显式清空）仍须整体验证。
    pub fn disable_only(&self) -> bool {
        self == &Self {
            active: Some(false),
            ..Self::default()
        }
    }

    /// 以当前值为底，套上要改的字段，整体再校验一遍。
    pub fn apply(self, cur: &Webhook, allow_private: bool) -> Result<WebhookConfig, AppError> {
        let ops = self.ops.unwrap_or_else(|| cur.ops.clone());
        let method = check_method(self.method.as_deref().or(Some(&cur.method)))?;
        let headers = check_headers(self.headers.unwrap_or_else(|| cur.headers.clone()))?;
        let body_template = match self.body_template {
            None => cur.body_template.clone(),
            Some(None) => None,
            Some(Some(t)) if t.trim().is_empty() => None,
            Some(Some(t)) => Some(check_template(t)?),
        };
        Ok(WebhookConfig {
            name: match self.name {
                Some(n) => check_name(&n)?,
                None => cur.name.clone(),
            },
            ops: check_ops(&ops)?,
            field_ids: check_field_ids(self.field_ids.unwrap_or_else(|| cur.field_ids.clone()))?,
            url: match self.url {
                Some(u) => check_url(&u, allow_private)?,
                None => cur.url.clone(),
            },
            method,
            headers,
            body_template,
            secret: check_secret(self.secret)?,
            retries: check_retries(self.retries.or(Some(cur.retries)))?,
            active: self.active.unwrap_or(cur.active),
        })
    }
}

fn check_name(raw: &str) -> Result<String, AppError> {
    let name = raw.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_LEN {
        return Err(invalid("name", format!("长度必须是 1–{MAX_NAME_LEN}")));
    }
    Ok(name.to_string())
}

fn check_ops(ops: &[Op]) -> Result<Vec<Op>, AppError> {
    if ops.is_empty() {
        return Err(invalid("ops", "至少选一种：insert / update / delete"));
    }
    let mut out = Vec::with_capacity(ops.len());
    for op in [Op::Insert, Op::Update, Op::Delete] {
        if ops.contains(&op) {
            out.push(op);
        }
    }
    Ok(out)
}

fn check_field_ids(ids: Option<Vec<Uuid>>) -> Result<Option<Vec<Uuid>>, AppError> {
    match ids {
        None => Ok(None),
        Some(ids) => {
            let mut out: Vec<Uuid> = ids.clone();
            out.sort();
            out.dedup();
            if out.len() != ids.len() || out.is_empty() {
                return Err(invalid(
                    "fieldIds",
                    if out.is_empty() {
                        "不能是空数组（不限制字段就不传或传 null）"
                    } else {
                        "有重复的字段"
                    },
                ));
            }
            Ok(Some(out))
        }
    }
}

fn check_method(raw: Option<&str>) -> Result<String, AppError> {
    let m = raw.unwrap_or("POST").trim().to_ascii_uppercase();
    METHODS
        .iter()
        .find(|x| **x == m)
        .map(|x| x.to_string())
        .ok_or_else(|| invalid("method", "只能是 POST / PUT / PATCH"))
}

fn check_headers(headers: BTreeMap<String, String>) -> Result<BTreeMap<String, String>, AppError> {
    if headers.len() > MAX_HEADERS {
        return Err(invalid("headers", format!("最多 {MAX_HEADERS} 个")));
    }
    let mut out = BTreeMap::new();
    for (k, v) in headers {
        let key = k.trim().to_ascii_lowercase();
        if key.is_empty() || !key.bytes().all(is_token_byte) {
            return Err(invalid("headers", format!("「{k}」不是合法的 Header 名")));
        }
        if HEADER_NAME_FORBIDDEN.contains(&key.as_str()) {
            return Err(invalid(
                "headers",
                format!("「{k}」由发送方决定，不能在这里设"),
            ));
        }
        if v.len() > MAX_HEADER_VALUE_LEN || v.contains(['\r', '\n']) {
            return Err(invalid("headers", format!("「{k}」的值过长或含换行")));
        }
        out.insert(key, v);
    }
    Ok(out)
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

fn check_template(t: String) -> Result<String, AppError> {
    if t.len() > MAX_TEMPLATE_LEN {
        return Err(invalid("bodyTemplate", "模板最长 64 KB"));
    }
    walk_placeholders(&t, |_| true)
        .map(|_| t)
        .map_err(|reason| invalid("bodyTemplate", reason))
}

fn check_secret(raw: Option<String>) -> Result<SecretChange, AppError> {
    match raw {
        None => Ok(SecretChange::Keep),
        Some(s) if s.is_empty() => Ok(SecretChange::Clear),
        Some(s) if s.len() > MAX_SECRET_LEN => {
            Err(invalid("secret", format!("最长 {MAX_SECRET_LEN}")))
        }
        Some(s) => Ok(SecretChange::Set(s)),
    }
}

fn check_retries(raw: Option<i32>) -> Result<i32, AppError> {
    let n = raw.unwrap_or(DEFAULT_RETRIES);
    (0..=MAX_RETRIES)
        .contains(&n)
        .then_some(n)
        .ok_or_else(|| invalid("retries", format!("必须是 0–{MAX_RETRIES}")))
}

/// 校验目标地址。返回去掉首尾空白后的地址。
///
/// 默认拒绝内网 / 本机地址（WEBHOOK_TARGET_REJECTED）：有写权限的人不该能拿 Webhook 探测内网。
/// 按字面判断、不解析域名——够挡住手滑，不是安全边界；自己部署要推到局域网服务时用
/// 系统设置里的「允许推到内网地址」（automation.webhookAllowPrivate）放开。
pub fn check_url(raw: &str, allow_private: bool) -> Result<String, AppError> {
    let url = raw.trim();
    if url.is_empty() || url.len() > MAX_URL_LEN {
        return Err(invalid("url", format!("长度必须是 1–{MAX_URL_LEN}")));
    }
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| invalid("url", "必须是 http:// 或 https:// 开头的完整地址"))?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(invalid("url", "只支持 http / https"));
    }
    // authority = 主机部分，到第一个 / ? # 为止；去掉 userinfo（@ 之前）
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let hostport = authority.rsplit('@').next().unwrap_or("");
    let host = match hostport.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or("").to_string(),
        None => hostport.split(':').next().unwrap_or("").to_string(),
    };
    if host.is_empty() {
        return Err(invalid("url", "缺少主机名"));
    }
    if !allow_private && host_is_private(&host) {
        return Err(AppError::new(
            ErrorCode::WebhookTargetRejected,
            "Webhook 目标是内网 / 本机地址，默认不允许（防止有写权限的人拿它探测内网）。自己部署、要推到局域网里的服务时，让管理员在「系统设置 → 自动化」里打开「允许推到内网地址」",
        )
        .with_details(serde_json::json!({ "field": "url", "host": host })));
    }
    Ok(url.to_string())
}

/// 主机名是不是内网 / 本机（按字面判断）。
pub fn host_is_private(host: &str) -> bool {
    let host = host
        .trim_end_matches('.')
        .trim_matches(['[', ']'])
        .to_ascii_lowercase();
    let bare = matches!(
        host.as_str(),
        "localhost" | "local" | "internal" | "home.arpa"
    );
    if bare
        || [".localhost", ".local", ".internal", ".home.arpa"]
            .iter()
            .any(|suffix| host.ends_with(suffix))
    {
        return true;
    }
    if let Ok(v4) = host.parse::<Ipv4Addr>() {
        return is_private_v4(v4);
    }
    if let Ok(v6) = host.parse::<Ipv6Addr>() {
        let s = v6.segments();
        // IPv4 映射 / 兼容地址：::ffff:a.b.c.d、::a.b.c.d
        if s[..5].iter().all(|x| *x == 0)
            && (s[5] == 0xffff || (s[5] == 0 && s[..6].iter().all(|x| *x == 0)))
        {
            return is_private_v4(Ipv4Addr::new(
                (s[6] >> 8) as u8,
                s[6] as u8,
                (s[7] >> 8) as u8,
                s[7] as u8,
            ));
        }
        let first = s[0];
        return v6.is_loopback()
            || v6.is_unspecified()
            || (first & 0xfe00) == 0xfc00 // fc00::/7 唯一本地
            || (first & 0xffc0) == 0xfe80; // fe80::/10 链路本地
    }
    false
}

fn is_private_v4(v: Ipv4Addr) -> bool {
    let [a, b, _, _] = v.octets();
    a == 0
        || a == 10
        || a == 127
        || (a == 100 && (64..=127).contains(&b))
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
}

// ══ 模板 ══

/// 模板能拿到的东西：默认载荷 + 表的字段清单（字段显示文本要用选项名）。
pub struct TemplateCtx<'a> {
    pub payload: &'a Value,
    pub schema: Option<&'a TableSchema>,
    pub link_labels: Option<&'a std::collections::HashMap<Uuid, String>>,
}

/// 逐个把 `{{key}}` 换成显示文本。key = 字段 id 或内置键；别的原样。
/// 模板已按 [check_template] 校验过，这里不做容错。
pub fn render(template: &str, ctx: &TemplateCtx<'_>) -> String {
    let mut out = String::with_capacity(template.len() + 64);
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                out.push_str(&resolve(after[..end].trim(), ctx));
                rest = &after[end + 2..];
            }
            None => {
                out.push_str(&rest[start..]);
                return out;
            }
        }
    }
    out.push_str(rest);
    out
}

/// 遍历模板里的占位符，任何一个不合法都返回 Err(原因)。
fn walk_placeholders(template: &str, mut visit: impl FnMut(&str) -> bool) -> Result<(), String> {
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let stray = &rest[..start];
        if stray.contains("}}") {
            return Err("多出一个 }}".into());
        }
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err("{{ 没有配对的 }}".into());
        };
        let key = &after[..end];
        if key.contains("{{") {
            return Err("占位符里不能再有 {{".into());
        }
        if key.trim().is_empty() {
            return Err("不能有空占位符 {{}}".into());
        }
        if !visit(key.trim()) {
            return Err(format!("不认识的占位符 {{{{{key}}}}}"));
        }
        rest = &after[end + 2..];
    }
    if rest.contains("}}") {
        return Err("多出一个 }}".into());
    }
    Ok(())
}

fn resolve(key: &str, ctx: &TemplateCtx<'_>) -> String {
    let p = ctx.payload;
    let builtin = match key {
        "recordId" => p.get("recordId"),
        "record.version" => p
            .pointer("/after/version")
            .or_else(|| p.pointer("/before/version")),
        "event.op" => p.pointer("/event/op"),
        "event.occurredAt" => p.pointer("/event/occurredAt"),
        "event.tableId" => p.pointer("/event/tableId"),
        "event.tableName" => p.pointer("/event/tableName"),
        _ => None,
    };
    if let Some(v) = builtin {
        return plain_text(v);
    }
    // 字段 id：取 after，没有（删除 / 空）就取 before
    let pointer = format!("/after/data/{key}");
    let before_pointer = format!("/before/data/{key}");
    let v = p
        .pointer(&pointer)
        .or_else(|| p.pointer(&before_pointer))
        .cloned()
        .unwrap_or(Value::Null);
    let field = ctx.schema.and_then(|s| s.get_str(key));
    display_text_with_links(field, &v, ctx.link_labels)
}

/// 关联值用于文字模板时显示主字段，原始记录值仍保留 ID。
pub fn display_text_with_links(
    field: Option<&FieldDef>,
    value: &Value,
    labels: Option<&std::collections::HashMap<Uuid, String>>,
) -> String {
    if field.is_some_and(|f| f.ty.is_link())
        && let Some(ids) = value.as_array()
    {
        return ids
            .iter()
            .map(|id| {
                id.as_str()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .and_then(|id| labels.and_then(|names| names.get(&id)))
                    .map(String::as_str)
                    .unwrap_or("记录不可用")
            })
            .collect::<Vec<_>>()
            .join(", ");
    }
    display_text(field, value)
}

/// 不查字段的纯文本（内置键用）。
fn plain_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => format_number(n),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

/// 一个字段值的显示文本：选项 id → 选项名，多选逗号连接，空 = 空串。
pub fn display_text(field: Option<&FieldDef>, value: &Value) -> String {
    if field.is_some_and(|f| f.ty.is_file()) {
        return crate::file::summary(value);
    }
    match value {
        Value::Null => String::new(),
        Value::String(s) => match field.and_then(|f| f.choices().iter().find(|c| c.id == *s)) {
            Some(c) => c.name.clone(),
            None if field.is_some_and(|f| {
                matches!(
                    f.ty,
                    crate::field::FieldType::SingleSelect | crate::field::FieldType::MultiSelect
                )
            }) =>
            {
                "选项不可用".to_string()
            }
            None => s.clone(),
        },
        Value::Number(n) => format_number(n),
        Value::Bool(b) => b.to_string(),
        Value::Array(items) => items
            .iter()
            .map(|v| display_text(field, v))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => value.to_string(),
    }
}

/// 整数值的浮点不带回 .0（350.0 → 350）。
fn format_number(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        return i.to_string();
    }
    match n.as_f64() {
        Some(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
        Some(f) => f.to_string(),
        None => n.to_string(),
    }
}

// ══ 发送 ══

/// 实际发出去的请求（投递日志里的 `request`）。签名头和 X-Mt-* 由发送方在发的时候加，不在这里。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutgoingRequest {
    pub method: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

/// 按配置把载荷变成要发的请求：套模板（没模板 = 默认载荷的 JSON）、补 Content-Type。
pub fn build_request(
    method: &str,
    url: &str,
    headers: &BTreeMap<String, String>,
    body_template: Option<&str>,
    ctx: &TemplateCtx<'_>,
) -> OutgoingRequest {
    let body = match body_template {
        Some(t) => render(t, ctx),
        None => serde_json::to_string(ctx.payload).expect("载荷是 jsonb 来的，一定能序列化"),
    };
    let mut headers = headers.clone();
    headers
        .entry("content-type".into())
        .or_insert_with(|| "application/json".into());
    OutgoingRequest {
        method: method.to_string(),
        url: url.to_string(),
        headers,
        body,
    }
}

/// `X-Mt-Signature` 的值：sha256=<HMAC-SHA256(密钥, "<Unix 秒>.<请求体>")>。
pub fn sign(secret: &str, unix_secs: i64, body: &str) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC 接受任意长度的密钥");
    mac.update(unix_secs.to_string().as_bytes());
    mac.update(b".");
    mac.update(body.as_bytes());
    let digest = mac.finalize().into_bytes();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256={hex}")
}

/// 入站 Webhook 的签名值：`sha256=<HMAC-SHA256(密钥, 签名输入)>`，签名输入由调用方拼好
/// （见 `hook::signature_input`）。与出站的 [sign] 同一套 HMAC，不共享格式。
pub fn sign_input(secret: &[u8], input: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC 接受任意长度的密钥");
    mac.update(input);
    let digest = mac.finalize().into_bytes();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256={hex}")
}

/// 入站签名比对：先把 presented 按同一密钥重算一遍再做常量时间比较，格式不对直接 false。
pub fn verify_input(secret: &[u8], input: &[u8], presented: &str) -> bool {
    constant_time_eq(sign_input(secret, input).as_bytes(), presented.as_bytes())
}

/// 常量时间比较：长度不同直接 false，但值的比较不提前退出。
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 一次发送的下场。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Success,
    /// 不再重试：4xx（408 / 429 除外）、3xx
    Permanent,
    /// 等一会儿再发：5xx / 408 / 429 / 连不上 / 超时
    Retryable,
}

pub fn classify(status: Option<u16>) -> Outcome {
    match status {
        Some(s) if (200..300).contains(&s) => Outcome::Success,
        Some(s) if (300..500).contains(&s) && s != 408 && s != 429 => Outcome::Permanent,
        _ => Outcome::Retryable,
    }
}

/// 第 attempts 次失败后要等多久；用完梯度就按最后一个。
pub fn retry_delay(attempts: i32) -> i64 {
    RETRY_DELAYS_SECS[((attempts.max(1) - 1) as usize).min(RETRY_DELAYS_SECS.len() - 1)]
}

// ══ 投递记录 ══

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeliveryStatus {
    Pending,
    Sending,
    Success,
    Failed,
    Skipped,
}

impl DeliveryStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            DeliveryStatus::Pending => "pending",
            DeliveryStatus::Sending => "sending",
            DeliveryStatus::Success => "success",
            DeliveryStatus::Failed => "failed",
            DeliveryStatus::Skipped => "skipped",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "pending" => DeliveryStatus::Pending,
            "sending" => DeliveryStatus::Sending,
            "success" => DeliveryStatus::Success,
            "failed" => DeliveryStatus::Failed,
            "skipped" => DeliveryStatus::Skipped,
            _ => return None,
        })
    }
}

/// 一条投递记录（投递日志）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookDelivery {
    pub id: Uuid,
    pub webhook_id: Uuid,
    /// 事件被清理后为空
    pub event_id: Option<Uuid>,
    pub record_id: Option<Uuid>,
    /// 「发送测试」产生的为空
    pub op: Option<Op>,
    pub status: DeliveryStatus,
    pub attempts: i32,
    /// 实际发出的请求；还没发过 = None
    pub request: Option<OutgoingRequestJson>,
    pub response_status: Option<i32>,
    pub response_body: Option<String>,
    pub error: Option<String>,
    pub ms: Option<i32>,
    #[serde(serialize_with = "opt_ts", skip_serializing_if = "Option::is_none")]
    pub next_attempt_at: Option<DateTime<Utc>>,
    #[serde(with = "crate::time::ts_ms")]
    pub created_at: DateTime<Utc>,
    #[serde(serialize_with = "opt_ts", skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
}

/// 日志里的请求：与 [OutgoingRequest] 同形，但从库里读出来是现成的 JSON。
pub type OutgoingRequestJson = Value;

fn opt_ts<S: Serializer>(dt: &Option<DateTime<Utc>>, s: S) -> Result<S::Ok, S::Error> {
    match dt {
        Some(dt) => s.serialize_str(&crate::time::fmt(*dt)),
        None => s.serialize_none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn field(key: &str, ty: &str, choices: serde_json::Value) -> FieldDef {
        serde_json::from_value(json!({
            "id": Uuid::new_v4(), "tableId": Uuid::nil(), "key": key, "name": key, "type": ty,
            "options": { "choices": choices },
            "isPrimary": false, "isRequired": false,
            "createdAt": "2026-12-10T00:00:00.000Z", "updatedAt": "2026-12-10T00:00:00.000Z"
        }))
        .expect("字段定义")
    }

    #[test]
    fn url_policy() {
        for h in [
            "127.0.0.1",
            "10.1.2.3",
            "172.20.1.1",
            "192.168.1.100",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
        ] {
            assert!(host_is_private(h), "{h}");
        }
        for h in [
            "172.32.1.1",
            "8.8.8.8",
            "100.63.0.1",
            "example.com",
            "2001:db8::1",
        ] {
            assert!(!host_is_private(h), "{h}");
        }
        for h in [
            "localhost",
            "NAS.local",
            "a.internal",
            "x.home.arpa",
            "::1",
            "fe80::1",
            "fd00::1",
            "::ffff:192.168.1.5",
            "[::1]",
        ] {
            assert!(host_is_private(h), "{h}");
        }

        assert_eq!(
            check_url(" https://a.example/x ", false).unwrap(),
            "https://a.example/x"
        );
        assert_eq!(
            check_url("HTTPS://Example.com/hook", false).unwrap(),
            "HTTPS://Example.com/hook"
        );
        assert!(check_url("ftp://a.example", false).is_err());
        assert!(check_url("a.example", false).is_err());
        assert!(check_url("http://", false).is_err());
        assert!(check_url("http://u:p@internal:80/x", false).is_err());
        let err = check_url("http://192.168.1.5:8123/api", false).unwrap_err();
        assert_eq!(err.code, ErrorCode::WebhookTargetRejected);
        assert_eq!(err.details.unwrap()["host"], "192.168.1.5");
        assert_eq!(
            check_url("http://192.168.1.5:8123/api", true).unwrap(),
            "http://192.168.1.5:8123/api"
        );
    }

    #[test]
    fn template_check() {
        for ok in ["{}", "{{a}}{{b}}", "中文 {{a}} 中文"] {
            assert!(check_template(ok.into()).is_ok(), "{ok}");
        }
        for bad in [
            "{{",
            "}}",
            "{{a}}{{",
            "{{ }}",
            "{{ {{a}} }}",
            "a }} b",
            "{{a}}}}",
        ] {
            assert!(check_template(bad.into()).is_err(), "{bad}");
        }
    }

    #[test]
    fn linked_template_uses_names_without_changing_payload() {
        let mut link = field("客户", "singleLineText", json!([]));
        link.ty = crate::field::FieldType::Link;
        let field_id = link.id;
        let linked = Uuid::new_v4();
        let schema = TableSchema::new(Uuid::nil(), vec![link]);
        let payload = json!({ "after": { "data": { field_id.to_string(): [linked] } } });
        let labels = std::collections::HashMap::from([(linked, "甲公司".to_string())]);
        let ctx = TemplateCtx {
            payload: &payload,
            schema: Some(&schema),
            link_labels: Some(&labels),
        };
        assert_eq!(
            render(&format!("客户 {{{{{field_id}}}}}"), &ctx),
            "客户 甲公司"
        );
        assert_eq!(
            payload["after"]["data"][field_id.to_string()],
            json!([linked])
        );
        let missing = TemplateCtx {
            link_labels: None,
            ..ctx
        };
        assert_eq!(
            render(&format!("{{{{{field_id}}}}}"), &missing),
            "记录不可用"
        );
    }

    #[test]
    fn render_text() {
        let choices = json!([{"id":"c1","name":"急"},{"id":"c2","name":"重要"}]);
        let sel = field("s", "singleSelect", choices.clone());
        let tags = field("tags", "multiSelect", choices);
        let text = field("t", "singleLineText", json!([]));
        let (k_sel, k_tags, k_text) =
            (sel.id.to_string(), tags.id.to_string(), text.id.to_string());
        let schema = TableSchema::new(Uuid::nil(), vec![sel, tags, text]);
        let payload = json!({
            "event": { "op": "update", "occurredAt": "2026-12-10T13:53:35.983Z", "tableName": "流水" },
            "recordId": "r1",
            "after": { "version": 4, "data": {
                k_text.clone(): "午饭", k_tags.clone(): ["c1", "c2"], k_sel.clone(): "c2",
                "n": 350.0, "pi": 2.5, "ok": true, "none": null } },
            "before": null
        });
        let ctx = TemplateCtx {
            payload: &payload,
            schema: Some(&schema),
            link_labels: None,
        };
        assert_eq!(
            render(format!("{{{{{k_text}}}}} 花了 {{{{n}}}}，{{{{event.op}}}}@{{{{event.tableName}}}} v{{{{record.version}}}}").as_str(), &ctx),
            "午饭 花了 350，update@流水 v4"
        );
        assert_eq!(
            render(format!("{{{{{k_sel}}}}}|{{{{{k_tags}}}}}|{{{{pi}}}}|{{{{ok}}}}|{{{{none}}}}|{{{{nope}}}}|{{{{recordId}}}}").as_str(), &ctx),
            "重要|急,重要|2.5|true|||r1"
        );
        assert_eq!(render("没有占位符 {{{{x", &ctx), "没有占位符 {{{{x");

        // 删除事件：after 为空就取 before
        let deleted = TemplateCtx {
            payload: &json!({ "before": { "data": { k_text.clone(): "旧值" } } }),
            schema: Some(&schema),
            link_labels: None,
        };
        assert_eq!(
            render(format!("{{{{{k_text}}}}}").as_str(), &deleted),
            "旧值"
        );

        // 没有字段清单：选项 id 原样输出
        let bare = TemplateCtx {
            payload: &payload,
            schema: None,
            link_labels: None,
        };
        assert_eq!(render(format!("{{{{{k_sel}}}}}").as_str(), &bare), "c2");

        let headers: BTreeMap<String, String> = [("x-a".to_string(), "1".to_string())].into();
        let template = format!(r#"{{"t":"{{{{{k_text}}}}}"}}"#);
        let req = build_request(
            "POST",
            "https://a.example/h",
            &headers,
            Some(&template),
            &ctx,
        );
        assert_eq!(req.body, r#"{"t":"午饭"}"#);
        assert_eq!(req.headers["content-type"], "application/json");
        assert_eq!(req.headers["x-a"], "1");
        let dflt = build_request(
            "POST",
            "https://a.example/h",
            &Default::default(),
            None,
            &ctx,
        );
        assert_eq!(dflt.body, serde_json::to_string(&payload).unwrap());
        assert_eq!(dflt.headers.len(), 1);
    }

    #[test]
    fn signature_matches_openssl() {
        // printf '%s' '1700000000.hello' | openssl dgst -sha256 -hmac 'topsecret'
        assert_eq!(
            sign("topsecret", 1_700_000_000, "hello"),
            "sha256=30820305c565575343b1d197889906aafe58474fb21ad0ae03d1f7598d81528e"
        );
    }

    #[test]
    fn classify_and_delay() {
        assert_eq!(classify(Some(200)), Outcome::Success);
        assert_eq!(classify(Some(204)), Outcome::Success);
        assert_eq!(classify(Some(301)), Outcome::Permanent);
        assert_eq!(classify(Some(404)), Outcome::Permanent);
        assert_eq!(classify(Some(408)), Outcome::Retryable);
        assert_eq!(classify(Some(429)), Outcome::Retryable);
        assert_eq!(classify(Some(503)), Outcome::Retryable);
        assert_eq!(classify(None), Outcome::Retryable);
        assert_eq!(retry_delay(1), 30);
        assert_eq!(retry_delay(5), 7200);
        assert_eq!(retry_delay(9), 7200);
    }

    fn base() -> CreateWebhook {
        CreateWebhook {
            name: "n".into(),
            ops: None,
            field_ids: None,
            url: "https://a.example".into(),
            method: None,
            headers: None,
            body_template: None,
            secret: None,
            retries: None,
            active: None,
        }
    }

    #[test]
    fn create_normalises() {
        let mut c = base();
        c.name = " 同步 ".into();
        c.ops = Some(vec![Op::Update, Op::Update, Op::Insert]);
        c.url = "HTTPS://Example.com/hook".into();
        c.method = Some("post".into());
        c.headers = Some([("X-Token".to_string(), "a".to_string())].into());
        c.body_template = Some("  ".into());
        c.secret = Some(String::new());
        let cfg = c.into_config(false).unwrap();
        assert_eq!(cfg.name, "同步");
        assert_eq!(cfg.ops, vec![Op::Insert, Op::Update]);
        assert_eq!(cfg.method, "POST");
        assert_eq!(cfg.headers.keys().collect::<Vec<_>>(), vec!["x-token"]);
        assert_eq!(cfg.body_template, None);
        assert_eq!(cfg.secret, SecretChange::Clear);
        assert_eq!(cfg.retries, 3);
        assert!(cfg.active);
    }

    #[test]
    fn create_rejects() {
        let mut c = base();
        c.ops = Some(vec![]);
        assert_eq!(
            c.clone().into_config(false).unwrap_err().details.unwrap()["field"],
            "ops"
        );
        c = base();
        c.method = Some("GET".into());
        assert_eq!(
            c.clone().into_config(false).unwrap_err().details.unwrap()["field"],
            "method"
        );
        c = base();
        c.headers = Some([("Host".to_string(), "x".to_string())].into());
        assert_eq!(
            c.clone().into_config(false).unwrap_err().details.unwrap()["field"],
            "headers"
        );
        c = base();
        c.retries = Some(9);
        assert_eq!(
            c.clone().into_config(false).unwrap_err().details.unwrap()["field"],
            "retries"
        );
        c = base();
        c.body_template = Some("{{a".into());
        assert_eq!(
            c.clone().into_config(false).unwrap_err().details.unwrap()["field"],
            "bodyTemplate"
        );
        c = base();
        c.field_ids = Some(vec![]);
        assert_eq!(
            c.clone().into_config(false).unwrap_err().details.unwrap()["field"],
            "fieldIds"
        );
        c = base();
        c.url = "http://127.0.0.1:8080".into();
        assert_eq!(
            c.clone().into_config(false).unwrap_err().code,
            ErrorCode::WebhookTargetRejected
        );
        assert!(c.into_config(true).is_ok());
    }

    #[test]
    fn patch_tri_state() {
        let cur = Webhook {
            id: Uuid::nil(),
            table_id: Uuid::nil(),
            name: "旧".into(),
            ops: vec![Op::Insert],
            field_ids: Some(vec![Uuid::max()]),
            url: "https://a.example".into(),
            method: "PUT".into(),
            headers: Default::default(),
            body_template: Some("{{t}}".into()),
            has_secret: true,
            retries: 1,
            active: true,
            created_at: crate::time::now_ms(),
            updated_at: crate::time::now_ms(),
        };
        // 没传 = 不改
        let p: PatchWebhook = serde_json::from_value(json!({ "name": "新" })).unwrap();
        let cfg = p.apply(&cur, false).unwrap();
        assert_eq!(cfg.name, "新");
        assert_eq!(cfg.ops, vec![Op::Insert]);
        assert_eq!(cfg.field_ids, Some(vec![Uuid::max()]));
        assert_eq!(cfg.body_template.as_deref(), Some("{{t}}"));
        assert_eq!(cfg.method, "PUT");
        assert_eq!(cfg.secret, SecretChange::Keep);
        // 传 null = 清空；secret 空串 = 清掉
        let p: PatchWebhook =
            serde_json::from_value(json!({ "fieldIds": null, "bodyTemplate": null, "secret": "" }))
                .unwrap();
        let cfg = p.apply(&cur, false).unwrap();
        assert_eq!(cfg.field_ids, None);
        assert_eq!(cfg.body_template, None);
        assert_eq!(cfg.secret, SecretChange::Clear);
        // 整体再校验：改出个内网地址也不行
        let p: PatchWebhook =
            serde_json::from_value(json!({ "url": "http://10.0.0.1/x" })).unwrap();
        assert_eq!(
            p.apply(&cur, false).unwrap_err().code,
            ErrorCode::WebhookTargetRejected
        );
    }
}
