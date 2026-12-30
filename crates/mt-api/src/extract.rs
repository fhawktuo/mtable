//! 提取器：axum 默认的拒绝响应是纯文本的 400 / 413 / 415，这里统一换成带错误码的 JSON。
//!
//! - [Body]：JSON 请求体。语法错 / 类型错 → 400 VALIDATION_FAILED，`details.field` 是出错的 JSON 路径
//!   （如 `fields[2].options.precision`）；没带或带错 Content-Type → 415；超过 2 MB → 413。
//! - [OptBody]：可有可无的 JSON 请求体（没有请求体算 None）。
//! - [Id]：路径里的 id。不是 UUID → 400，`details.field` 是路径参数名。
//! - [Params]：查询串（原样的字符串 map），由各接口自己解释，保证错误码一致。

use std::collections::HashMap;

use axum::{
    body::to_bytes,
    extract::{FromRequest, FromRequestParts, Query, RawPathParams, Request},
    http::request::Parts,
};
use mt_core::error::{AppError, ErrorCode};
use mt_core::field::invalid;
use mt_core::query::{Maybe, RecordQuery};
use mt_core::record::parse_expected_version;
use mt_core::stats::GroupByParam;
use serde::de::DeserializeOwned;
use serde_json::error::Category;
use uuid::Uuid;

use crate::error::ApiError;

/// 请求体上限（合同 §0）。
pub const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

/// 请求体本身在 `details.field` 里的名字。
pub const BODY_ROOT: &str = "(body)";

/// 仅对显式配置的大 JSON 路由覆盖默认值，普通 JSON 仍限制为 2 MiB。
#[derive(Clone, Copy)]
pub(crate) struct JsonLimit(pub usize);

fn too_large(limit: usize) -> AppError {
    AppError::new(
        ErrorCode::PayloadTooLarge,
        format!("请求体超过 {} MB", limit / 1024 / 1024),
    )
}

/// JSON 请求体。
pub struct Body<T>(pub T);

impl<S, T> FromRequest<S> for Body<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, _state: &S) -> Result<Self, Self::Rejection> {
        let is_json = req
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| {
                let essence = ct
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                essence == "application/json"
                    || (essence.starts_with("application/") && essence.ends_with("+json"))
            });
        if !is_json {
            return Err(ApiError(AppError::new(
                ErrorCode::UnsupportedMediaType,
                "Content-Type 必须是 application/json",
            )));
        }
        let limit = req
            .extensions()
            .get::<JsonLimit>()
            .map_or(MAX_BODY_BYTES, |v| v.0);
        let bytes = to_bytes(req.into_body(), limit).await.map_err(|e| {
            // to_bytes 的上限含等号：刚好达到限制的放行，超出的抛 LengthLimitError。
            let over = std::error::Error::source(&e)
                .is_some_and(|s| s.is::<http_body_util::LengthLimitError>());
            if over {
                too_large(limit)
            } else {
                AppError::new(ErrorCode::ValidationFailed, "读取请求体失败").with_source(e)
            }
        })?;
        // 逐键跟踪反序列化位置，出错时才知道是哪个字段（serde 自己只报行列）。
        let mut de = serde_json::Deserializer::from_slice(&bytes);
        let value: T = serde_path_to_error::deserialize(&mut de)
            .map_err(|e| ApiError(decode_error(BODY_ROOT, e)))?;
        // 值读完之后必须正好到末尾，后面不能再有多余的内容。
        de.end()
            .map_err(|e| ApiError(decode_json_error(BODY_ROOT, "", e)))?;
        Ok(Body(value))
    }
}

/// 可有可无的 JSON 请求体：没有请求体 → None；有就必须是合法的 JSON（规则同 [Body]）。
/// 公开邀请的接受用它（合同 API-M4 §2.2）：带 Cookie 不传体 = 以当前身份加入，传了体 = 新建账号。
pub struct OptBody<T>(pub Option<T>);

impl<S, T> FromRequest<S> for OptBody<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let (parts, body) = req.into_parts();
        let bytes = to_bytes(body, MAX_BODY_BYTES).await.map_err(|e| {
            let over = std::error::Error::source(&e)
                .is_some_and(|s| s.is::<http_body_util::LengthLimitError>());
            if over {
                too_large(MAX_BODY_BYTES)
            } else {
                AppError::new(ErrorCode::ValidationFailed, "读取请求体失败").with_source(e)
            }
        })?;
        if bytes.is_empty() {
            return Ok(OptBody(None));
        }
        // 请求体已经读出来了：原样装回去，走 [Body] 的同一套校验（Content-Type、字段定位）
        let req = Request::from_parts(parts, axum::body::Body::from(bytes));
        Ok(OptBody(Some(Body::from_request(req, state).await?.0)))
    }
}

/// 把「带路径」的反序列化错误翻译成 VALIDATION_FAILED。
///
/// `root` 是这段 JSON 在请求里的名字：请求体本身用 `(body)`，查询串里的 `filter` 参数就用 `filter`。
pub fn decode_error(root: &str, err: serde_path_to_error::Error<serde_json::Error>) -> AppError {
    // serde_path_to_error 的根路径显示成一个点（".name"），去掉它。
    decode_json_error(
        root,
        err.path().to_string().trim_start_matches('.'),
        err.into_inner(),
    )
}

/// `path` 为空表示错误就发生在根上。
fn decode_json_error(root: &str, path: &str, err: serde_json::Error) -> AppError {
    let field = |leaf: Option<&str>| {
        // 请求体本身：路径就是字段名，不用再冠一层；查询串参数：参数名在最前。
        let mut parts: Vec<&str> = Vec::new();
        if root != BODY_ROOT {
            parts.push(root);
        }
        if !path.is_empty() {
            parts.push(path);
        }
        if let Some(leaf) = leaf {
            parts.push(leaf);
        }
        if parts.is_empty() {
            BODY_ROOT.to_string()
        } else {
            parts.join(".")
        }
    };
    // 路径的末段就是这个键（duplicate field 在读它的值时才报错）→ 不再拼一遍。
    let last = path.rsplit('.').next().unwrap_or("");
    let key = |name: &str| {
        if last == name {
            field(None)
        } else {
            field(Some(name))
        }
    };

    let full = err.to_string();
    let msg = full.rfind(" at line ").map(|i| &full[..i]).unwrap_or(&full);
    match err.classify() {
        Category::Io => AppError::new(
            ErrorCode::ValidationFailed,
            format!("读取请求体失败：{msg}"),
        )
        .with_source(err),
        // 语法错误时字段路径不可靠（可能停在半个键上），只报根 + 行列。
        Category::Syntax | Category::Eof => {
            let root_only = if root == BODY_ROOT { BODY_ROOT } else { root };
            invalid(
                root_only,
                format!(
                    "不是合法的 JSON：第 {} 行第 {} 列，{}",
                    err.line(),
                    err.column(),
                    msg
                ),
            )
        }
        Category::Data => {
            // serde 的数据类错误是英文。三种最常见的翻成人话，其余原样带上（字段路径已经够定位）。
            let (kind, rest) = msg.split_once(" `").unwrap_or(("", ""));
            match kind {
                "missing field" => invalid(&field(Some(quoted(rest))), "缺少必填项"),
                "unknown field" => {
                    let expected = msg.split(", expected ").nth(1).unwrap_or("");
                    invalid(
                        &key(quoted(rest)),
                        format!(
                            "不认识的字段，允许：{}",
                            expected.trim_start_matches("one of ")
                        ),
                    )
                }
                "duplicate field" => invalid(&key(quoted(rest)), "重复的键"),
                _ => invalid(&field(None), msg),
            }
        }
    }
}

/// `rest` 是「键名`…」里第一个反引号之后的部分，取出键名。
fn quoted(rest: &str) -> &str {
    rest.split('`').next().unwrap_or("")
}

/// 路径里的第一个 id（路由的第一段路径参数）。
pub struct Id(pub Uuid);

impl<S> FromRequestParts<S> for Id
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let params = RawPathParams::from_request_parts(parts, state)
            .await
            .map_err(|e| ApiError(AppError::internal(e.body_text())))?;
        let (name, value) = params.iter().next().expect("路由声明了路径参数");
        path_id(name, value).map(Id)
    }
}

/// 路径里的最后一段（原样文本，做了百分号解码）：/comments/{id}/reactions/{emoji}。
pub struct LastText(pub String);

impl<S> FromRequestParts<S> for LastText
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let params = RawPathParams::from_request_parts(parts, state)
            .await
            .map_err(|e| ApiError(AppError::internal(e.body_text())))?;
        let (name, value) = params.iter().last().expect("路由声明了路径参数");
        let bytes = percent_decode(value);
        let text = String::from_utf8(bytes)
            .map_err(|_| mt_core::field::invalid(name, "路径不是合法的 UTF-8"))?;
        Ok(LastText(text))
    }
}

/// 百分号解码（路径段里的 %XX；浏览器会把表情编成这样）。
fn percent_decode(raw: &str) -> Vec<u8> {
    let b = raw.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// 路径里的第二个 id（两段路径参数的路由：/automations/{id}/runs/{runId}、
/// /records/{id}/buttons/{fieldId}/click）。
pub struct Id2(pub Uuid);

impl<S> FromRequestParts<S> for Id2
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let params = RawPathParams::from_request_parts(parts, state)
            .await
            .map_err(|e| ApiError(AppError::internal(e.body_text())))?;
        let (name, value) = params.iter().nth(1).expect("路由声明了第二个路径参数");
        path_id(name, value).map(Id2)
    }
}

/// 路径里的第三个 id（如 `/automations/{id}/runs/{runId}/deliveries/{deliveryId}`）。
pub struct Id3(pub Uuid);

impl<S> FromRequestParts<S> for Id3
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let params = RawPathParams::from_request_parts(parts, state)
            .await
            .map_err(|e| ApiError(AppError::internal(e.body_text())))?;
        let (name, value) = params.iter().nth(2).expect("路由声明了第三个路径参数");
        path_id(name, value).map(Id3)
    }
}

fn path_id(name: &str, value: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(value).map_err(|_| {
        ApiError(
            AppError::new(ErrorCode::ValidationFailed, format!("{name} 必须是 UUID")).with_details(
                serde_json::json!({ "field": name, "reason": "必须是 UUID", "value": value }),
            ),
        )
    })
}

/// 查询串，原样的字符串 map。各接口自己解释，保证错误码一致。
#[derive(Debug, Clone, Default)]
pub struct Params(pub HashMap<String, String>);

impl<S> FromRequestParts<S> for Params
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        Query::<HashMap<String, String>>::from_request_parts(parts, state)
            .await
            .map(|Query(m)| Params(m))
            .map_err(|e| ApiError(invalid("query", format!("查询串不合法：{}", e.body_text()))))
    }
}

/// `expectedVersion=N` 查询参数；没带 = 不校验版本。
pub fn expected_version(p: &HashMap<String, String>) -> Result<Option<i32>, ApiError> {
    parse_expected_version(p.get("expectedVersion").map(String::as_str)).map_err(ApiError)
}

/// 查询串里 URL 编码的 JSON 参数（GET 查记录的 filter / sort）。
fn json_arg<T: DeserializeOwned>(name: &str, raw: &str) -> Result<T, AppError> {
    let mut de = serde_json::Deserializer::from_str(raw);
    match serde_path_to_error::deserialize(&mut de) {
        Err(e) => Err(decode_error(name, e)),
        Ok(v) => de
            .end()
            .map_err(|e| decode_json_error(name, "", e))
            .map(|_| v),
    }
}

/// GET 查记录的查询串 → [RecordQuery]（合同 §2.5）。
pub fn record_query(p: &HashMap<String, String>) -> Result<RecordQuery, ApiError> {
    const KNOWN: &[&str] = &["filter", "sort", "limit", "cursor", "timeZone", "groupBy"];
    if let Some(k) = p.keys().find(|k| !KNOWN.contains(&k.as_str())) {
        return Err(ApiError(invalid(k, "不认识的查询参数")));
    }
    let plain = |k: &str| p.get(k).map(String::as_str).filter(|v| !v.is_empty());
    Ok(RecordQuery {
        filter: match p.get("filter") {
            None => Maybe::Skip,
            Some(raw) => Maybe::Set(json_arg("filter", raw)?),
        },
        sort: match p.get("sort") {
            None => Maybe::Skip,
            Some(raw) => Maybe::Set(json_arg("sort", raw)?),
        },
        limit: match plain("limit") {
            None => None,
            Some(v) => Some(
                v.parse::<u64>()
                    .map_err(|_| invalid("limit", "必须是正整数"))?,
            ),
        },
        cursor: plain("cursor").map(str::to_string),
        time_zone: plain("timeZone").map(str::to_string),
        // 分组：字段 id、{ fieldId, granularity } 对象，或只含一项的数组（M2 只支持一层）
        group_by: match p.get("groupBy") {
            None => GroupByParam::none(),
            Some(raw) => json_arg("groupBy", raw)?,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mt_core::meta::CreateTable;
    use mt_core::query::RecordQuery;

    /// 反序列化失败时的 (field, reason)。
    fn err_of<T: DeserializeOwned>(src: &str) -> (String, String) {
        let mut de = serde_json::Deserializer::from_str(src);
        // 和真实请求走同一条路：先读值，再确认后面没有多余内容
        let e = match serde_path_to_error::deserialize::<_, T>(&mut de) {
            Err(e) => decode_error(BODY_ROOT, e),
            Ok(_) => match de.end() {
                Err(e) => decode_json_error(BODY_ROOT, "", e),
                Ok(()) => panic!("应当反序列化失败：{src}"),
            },
        };
        let d = e.details.expect("带 details");
        (
            d["field"].as_str().unwrap().to_string(),
            d["reason"].as_str().unwrap().to_string(),
        )
    }

    #[test]
    fn field_points_at_the_json_path() {
        assert_eq!(err_of::<CreateTable>("{}").0, "name");
        assert_eq!(err_of::<CreateTable>(r#"{"foo":1}"#).0, "foo");
        assert_eq!(
            err_of::<CreateTable>(r#"{"name":"a","fields":[{"name":"b","foo":1}]}"#).0,
            "fields[0].foo"
        );
        assert_eq!(
            err_of::<CreateTable>(r#"{"name":"a","fields":[{"name":"b","isRequired":"yes"}]}"#).0,
            "fields[0].isRequired"
        );
        assert_eq!(
            err_of::<RecordQuery>(r#"{"sort":[{"direction":"up"}]}"#).0,
            "sort[0].direction"
        );
    }

    #[test]
    fn untagged_and_hand_written_deserializers_are_located() {
        // FilterNode 是 untagged 枚举：说不出缺哪个键，但能指到出问题的那个元素
        assert_eq!(
            err_of::<RecordQuery>(r#"{"filter":{"children":[{"op":"eq"}]}}"#).0,
            "filter.children[0]"
        );
        // FieldOptions 是手写反序列化；中文占 3 字节也不影响定位
        let src = r#"{"name":"家庭","fields":[{"name":"金额","options":{"precision":"二"}}]}"#;
        let (f, _) = err_of::<CreateTable>(src);
        assert!(f.starts_with("fields[0].options"), "{f}");
    }

    #[test]
    fn reasons_are_human_readable() {
        // 字段的 name 是可选项（省略时用「字段 1」这种默认名），所以缺它不算错；表的 name 才是必填
        let (f, r) = err_of::<CreateTable>("{}");
        assert!(f == "name" && r == "缺少必填项", "{f} / {r}");
        let (f, r) = err_of::<CreateTable>(r#"{"name":"a","nope":1}"#);
        assert_eq!(f, "nope");
        assert!(r.starts_with("不认识的字段，允许："), "{r}");
        let (f, r) = err_of::<CreateTable>(r#"{"name":"a","name":"b"}"#);
        assert_eq!((f.as_str(), r.as_str()), ("name", "重复的键"));
        let (f, r) = err_of::<CreateTable>("{\"name\":");
        // 值没写完：只报根，行列负责精确定位
        assert!(
            f == "(body)" && r.starts_with("不是合法的 JSON：第 1 行"),
            "{f} / {r}"
        );
        assert_eq!(err_of::<CreateTable>("").0, "(body)");
        assert_eq!(err_of::<CreateTable>(r#"{"name":"a"} x"#).0, "(body)");
        let (f, r) = err_of::<CreateTable>(r#"{"name":1}"#);
        assert_eq!(f, "name");
        assert!(r.contains("invalid type"), "{r}");
    }
}
