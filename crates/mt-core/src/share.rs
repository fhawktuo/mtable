//! S1 视图公开链接：短期授权的签发 / 校验、发布输入校验、公开列的最小选项（合同 docs/API-M11.md §3）。
//!
//! token 原文只在创建 / 轮换时返回一次，库里只存 SHA-256 摘要。访客用 token 换到的短期授权
//!（grant）是以**token 摘要为密钥**的 HMAC：轮换换了摘要，旧授权自然验不过，服务端不必存任何会话状态。
//! 这一层零 IO：HMAC、base64url、校验规则都是纯函数，可以单测。

use chrono::{DateTime, Duration, Utc};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use uuid::Uuid;

use crate::error::{AppError, ErrorCode};
use crate::field::{FieldOptions, FieldType, invalid};
use crate::query::{FilterGroup, FilterNode};

/// 授权的前缀（和个人令牌的 `mt_` 区分，`identity::parse_bearer` 不会把它当登录凭据）。
pub const GRANT_PREFIX: &str = "ms1.";
/// 授权有效期（秒）：页面每次打开重新用 token 换一次，过期后 401 重新 open。
pub const GRANT_TTL_SECS: i64 = 3600;
/// 密码长度（按字符计）。
pub const PASSWORD_MIN_CHARS: usize = 4;
pub const PASSWORD_MAX_CHARS: usize = 64;
/// 有效期上限（天）：公开链接不该是永久的事，到期要人来续。
pub const MAX_EXPIRY_DAYS: i64 = 365;
/// 一条链接最多公开多少列。
pub const MAX_PUBLIC_COLUMNS: usize = 40;

/// 授权里带的事实：哪条链接、哪个版本、到什么时候。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantClaims {
    pub share_id: Uuid,
    pub version: i64,
    /// 过期时刻（毫秒时间戳）。
    pub exp: i64,
}

impl GrantClaims {
    pub fn new(share_id: Uuid, version: i64, now: DateTime<Utc>) -> Self {
        Self {
            share_id,
            version,
            exp: (now + Duration::seconds(GRANT_TTL_SECS)).timestamp_millis(),
        }
    }

    pub fn expires_at(&self) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(self.exp).unwrap_or_else(Utc::now)
    }

    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        now.timestamp_millis() >= self.exp
    }
}

/// 签发授权：`ms1.<payload>.<sig>`，payload = claims 的 JSON，sig = HMAC-SHA256(token 摘要, "ms1|" + payload)。
pub fn issue_grant(token_hash: &str, claims: &GrantClaims) -> String {
    let payload = b64_encode(&serde_json::to_vec(claims).expect("claims 一定能序列化"));
    let sig = b64_encode(&sign(token_hash.as_bytes(), &payload));
    format!("{GRANT_PREFIX}{payload}.{sig}")
}

/// 校验授权：前缀、结构、签名都要对。签名不对（轮换过）与格式不对都报 [ErrorCode::ViewShareRestricted]，
/// 外面不用区分——对访客都是「需要重新打开链接」。
pub fn verify_grant(token_hash: &str, grant: &str) -> Result<GrantClaims, AppError> {
    let claims = decode_grant(grant)?;
    let rest = grant
        .strip_prefix(GRANT_PREFIX)
        .expect("decode_grant 已校验前缀");
    let (payload, sig) = rest.split_once('.').expect("decode_grant 已校验结构");
    let mut mac =
        Hmac::<Sha256>::new_from_slice(token_hash.as_bytes()).expect("HMAC 接受任意长度密钥");
    mac.update(b"ms1|");
    mac.update(payload.as_bytes());
    // verify_slice 是常数时间比较
    mac.verify_slice(&b64_decode(sig).expect("decode_grant 已校验签名编码"))
        .map_err(|_| bad_grant())?;
    Ok(claims)
}

fn bad_grant() -> AppError {
    AppError::new(
        ErrorCode::ViewShareRestricted,
        "授权无效，请重新打开分享链接",
    )
    .with_details(serde_json::json!({ "reason": "grant_invalid" }))
}

/// 只解码不验签：先从里面拿到 share_id 才能去库里取密钥。调用方随后必须 [verify_grant]。
pub fn decode_grant(grant: &str) -> Result<GrantClaims, AppError> {
    let bad = || bad_grant();
    let Some(rest) = grant.strip_prefix(GRANT_PREFIX) else {
        return Err(bad());
    };
    let (payload, sig) = rest.split_once('.').ok_or_else(bad)?;
    if b64_decode(sig).is_none() {
        return Err(bad());
    }
    serde_json::from_slice(&b64_decode(payload).ok_or_else(bad)?).map_err(|_| bad())
}

/// 游标外面包一层：绑定链接 id 与版本。换了链接 / 轮换过，内层游标就取不出来（合同 §2.3）。
pub fn wrap_cursor(share_id: Uuid, version: i64, inner: &str) -> String {
    let body = serde_json::json!({ "s": share_id, "v": version, "c": inner });
    b64_encode(&serde_json::to_vec(&body).expect("游标一定能序列化"))
}

/// 解开 [wrap_cursor]：不是这条链接、不是这个版本 → [ErrorCode::CursorInvalid]。
pub fn unwrap_cursor(share_id: Uuid, version: i64, wrapped: &str) -> Result<String, AppError> {
    let bad = || {
        AppError::new(
            ErrorCode::CursorInvalid,
            "游标不属于这次分享，请从第一页重新开始",
        )
    };
    let body: serde_json::Value =
        serde_json::from_slice(&b64_decode(wrapped).ok_or_else(bad)?).map_err(|_| bad())?;
    if body["s"].as_str() != Some(&share_id.to_string()) || body["v"].as_i64() != Some(version) {
        return Err(bad());
    }
    body["c"].as_str().map(str::to_string).ok_or_else(bad)
}

fn sign(key: &[u8], payload: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC 接受任意长度密钥");
    mac.update(b"ms1|");
    mac.update(payload.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

// ── base64url（无填充）──

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(B64[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(B64[n as usize & 63] as char);
        }
    }
    out
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    for c in s.bytes() {
        let v = B64.iter().position(|b| *b == c)? as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

// ── 发布时的输入校验 ──

/// 视图保存的筛选里是否有「当前用户」这类动态值：发布后访客没有身份，这种筛选没法替访客解释，
/// 直接拒绝发布（合同 §2.1）。相对日历（is_within 的桶名或 `{kind, n}`）按访客请求的时刻算，不算动态值。
pub fn has_dynamic_value(filter: Option<&FilterGroup>) -> bool {
    fn walk_group(g: &FilterGroup) -> bool {
        g.children.iter().any(walk_node)
    }
    fn walk_node(n: &FilterNode) -> bool {
        match n {
            FilterNode::Group(g) => walk_group(g),
            FilterNode::Rule(r) => {
                crate::query::is_user_token(r.value.as_ref())
                    || crate::query::is_user_token(r.value2.as_ref())
            }
        }
    }
    filter.is_some_and(walk_group)
}

/// 公开密码：4–64 个字符（按字符不按字节）。空串等于不设密码，调用方先 `filter(|s| !s.is_empty())`。
pub fn validate_password(password: Option<&str>) -> Result<(), AppError> {
    let Some(pw) = password else {
        return Ok(());
    };
    let n = pw.chars().count();
    if !(PASSWORD_MIN_CHARS..=PASSWORD_MAX_CHARS).contains(&n) {
        return Err(invalid(
            "password",
            format!("密码长度需在 {PASSWORD_MIN_CHARS}–{PASSWORD_MAX_CHARS} 个字符之间"),
        ));
    }
    Ok(())
}

/// 有效期：必须在未来、且不超过一年。
pub fn validate_expiry(
    expires_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    let Some(t) = expires_at else {
        return Ok(());
    };
    if t <= now {
        return Err(invalid("expiresAt", "有效期必须在将来"));
    }
    if t > now + Duration::days(MAX_EXPIRY_DAYS) {
        return Err(invalid(
            "expiresAt",
            format!("有效期不能超过 {MAX_EXPIRY_DAYS} 天"),
        ));
    }
    Ok(())
}

/// 这个类型的列能不能公开。关联 / 汇总 / 附件 / 按钮 / 成员列都拒绝：它们的值要么指向别的记录
/// （需要再判目标行的权限），要么是内部文件地址（合同 §2.3 响应核对表）。
pub fn column_publishable(ty: FieldType) -> bool {
    matches!(
        ty,
        FieldType::SingleLineText
            | FieldType::LongText
            | FieldType::Number
            | FieldType::AutoNumber
            | FieldType::SingleSelect
            | FieldType::MultiSelect
            | FieldType::Checkbox
            | FieldType::Date
            | FieldType::DateTime
            | FieldType::CreatedAt
            | FieldType::UpdatedAt
            | FieldType::Formula
    )
}

/// 公开列只带展示要用的选项：数字的精度 / 格式 / 符号 / 满值，选项列的选项（id / 名称 / 颜色），
/// 公式的结果类型与显示配置。公式表达式、关联目标表、按钮绑定的自动化一律不出去。
pub fn public_options(ty: FieldType, options: &FieldOptions) -> serde_json::Value {
    // 先按字段自己的固定形状序列化（合同 §1 的 options 列），再只留展示要用的键
    let full = serde_json::to_value(options).unwrap_or(serde_json::Value::Null);
    let Some(obj) = full.as_object() else {
        return serde_json::Value::Null;
    };
    let keep: &[&str] = match ty {
        FieldType::SingleSelect | FieldType::MultiSelect => &["choices"],
        FieldType::Number | FieldType::AutoNumber => &["precision", "format", "symbol", "max"],
        FieldType::Formula => &["resultType", "display"],
        _ => return serde_json::Value::Null,
    };
    let mut out = serde_json::Map::new();
    for k in keep {
        if let Some(v) = obj.get(*k) {
            out.insert((*k).to_string(), v.clone());
        }
    }
    serde_json::Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::{Choice, NumberFormat};
    use crate::query::{Conj, FilterOp, FilterRule};

    fn group(value: serde_json::Value) -> FilterGroup {
        FilterGroup {
            conj: Conj::And,
            children: vec![FilterNode::Rule(FilterRule {
                field_id: "a".into(),
                op: FilterOp::Eq,
                value: Some(value),
                value2: None,
            })],
        }
    }

    #[test]
    fn b64_roundtrip_matches_known_vectors() {
        assert_eq!(b64_encode(b""), "");
        assert_eq!(b64_encode(b"a"), "YQ");
        assert_eq!(b64_encode(b"ab"), "YWI");
        assert_eq!(b64_encode(b"abc"), "YWJj");
        assert_eq!(b64_encode(b"\xff\xfe\xfd"), "__79");
        for s in ["", "YQ", "YWI", "YWJj", "__79"] {
            let d = b64_decode(s).unwrap();
            assert_eq!(b64_encode(&d), s);
        }
        assert!(b64_decode("Y=W").is_none());
    }

    #[test]
    fn grant_roundtrip_and_tamper_detection() {
        let key = "abc123";
        let claims = GrantClaims::new(Uuid::new_v4(), 3, Utc::now());
        let grant = issue_grant(key, &claims);
        assert!(grant.starts_with("ms1."));
        assert_eq!(verify_grant(key, &grant).unwrap(), claims);
        assert!(!claims.is_expired(Utc::now()));
        assert!(claims.is_expired(claims.expires_at()));
        // 换了密钥（轮换）→ 验不过
        assert_eq!(
            verify_grant("rotated", &grant).unwrap_err().code,
            ErrorCode::ViewShareRestricted
        );
        // 改 payload / 改签名 → 验不过
        let mut tampered = grant.clone();
        tampered.replace_range(5..6, if &grant[5..6] == "A" { "B" } else { "A" });
        assert!(verify_grant(key, &tampered).is_err());
        assert!(verify_grant(key, "mt_x.y").is_err());
        assert!(verify_grant(key, "ms1.nosig").is_err());
    }

    #[test]
    fn dynamic_values_are_detected_at_any_depth() {
        assert!(!has_dynamic_value(None));
        assert!(!has_dynamic_value(Some(&group(serde_json::json!("x")))));
        // is_within 的 {kind, n} 是相对日历，按访客请求的时刻算，不是动态值（Q1）。
        assert!(!has_dynamic_value(Some(&group(
            serde_json::json!({ "kind": "next_days", "n": 3 })
        ))));
        let me = group(serde_json::json!({ "token": "currentUser" }));
        assert!(has_dynamic_value(Some(&me)));
        let nested = FilterGroup {
            conj: Conj::Or,
            children: vec![
                FilterNode::Rule(FilterRule {
                    field_id: "b".into(),
                    op: FilterOp::Eq,
                    value: Some(serde_json::json!(1)),
                    value2: Some(serde_json::json!({ "token": "currentUser" })),
                }),
                FilterNode::Group(me),
            ],
        };
        assert!(has_dynamic_value(Some(&nested)));
    }

    #[test]
    fn password_and_expiry_rules() {
        assert!(validate_password(None).is_ok());
        assert!(validate_password(Some("abcd")).is_ok());
        assert!(validate_password(Some("密码密码")).is_ok());
        assert!(validate_password(Some("abc")).is_err());
        assert!(validate_password(Some(&"x".repeat(65))).is_err());
        let now = Utc::now();
        assert!(validate_expiry(None, now).is_ok());
        assert!(validate_expiry(Some(now + Duration::days(1)), now).is_ok());
        assert!(validate_expiry(Some(now), now).is_err());
        assert!(validate_expiry(Some(now + Duration::days(366)), now).is_err());
    }

    #[test]
    fn column_policy_and_minimal_options() {
        for ty in [
            FieldType::SingleLineText,
            FieldType::Number,
            FieldType::Formula,
            FieldType::Checkbox,
        ] {
            assert!(column_publishable(ty), "{ty:?}");
        }
        for ty in [
            FieldType::Link,
            FieldType::Rollup,
            FieldType::ConditionalRollup,
            FieldType::Attachment,
            FieldType::Button,
            FieldType::Collaborator,
            FieldType::CreatedBy,
            FieldType::UpdatedBy,
        ] {
            assert!(!column_publishable(ty), "{ty:?}");
        }
        let select = FieldOptions::Select {
            choices: vec![Choice {
                id: "c1".into(),
                name: "进行中".into(),
                color: Some("blue".into()),
            }],
        };
        let v = public_options(FieldType::SingleSelect, &select);
        assert_eq!(v["choices"][0]["name"], "进行中");
        let number = FieldOptions::Number {
            precision: Some(2),
            format: Some(NumberFormat::Currency),
            symbol: Some("$".into()),
            max: None,
        };
        assert_eq!(public_options(FieldType::Number, &number)["symbol"], "$");
        let formula = FieldOptions::Formula {
            source: None,
            sources: Default::default(),
            expression: "{金额} * 2".into(),
            result_type: crate::formula::FormulaType::Number,
            display: None,
        };
        let v = public_options(FieldType::Formula, &formula);
        assert!(v.get("expression").is_none(), "公式表达式不能公开");
        assert_eq!(v["resultType"], "number");
        assert!(public_options(FieldType::Link, &FieldOptions::None).is_null());
    }
}
