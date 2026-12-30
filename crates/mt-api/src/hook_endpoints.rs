//! T3 入站 Webhook（合同 docs/API-M12.md）。
//!
//! 两类接口：
//! - 管理（editor，只认会话）：在**已发布**的 `webhook_received` 自动化下建端点、查看、轮换凭据、停用。
//!   凭据原文只在创建 / 轮换的响应里出现一次：库里 Bearer 模式只存 SHA-256 摘要，签名模式存摘要 +
//!   加密的密钥（验签要用）。审计记端点 id、操作、版本，不记凭据。
//! - 公开 `POST /public/hooks/{endpointId}`：没有浏览器 Origin 的机器对机器请求。顺序固定——
//!   体积上限 → 端点 → 凭据 → 仍开放 → 频率 → 正文校验 → 去重入队。
//!   Cookie、个人令牌在这里**不是**凭据；身份中间件认出来的登录态与本接口无关。

use axum::{
    Json,
    body::to_bytes,
    extract::{FromRequest, Request, State},
    http::{HeaderMap, StatusCode, header},
};
use chrono::Utc;
use mt_core::{
    automation::TriggerType,
    error::{AppError, ErrorCode},
    field::invalid,
    hook::{
        self, EVENT_ID_KEY, HOOK_TIMESTAMP_WINDOW_SECS, HOOK_TOKEN_PREFIX, MAX_HOOK_BODY_BYTES,
    },
    live::Entity,
    webhook,
};
use mt_db::{
    DEFAULT_WORKSPACE_ID, automations,
    error::not_found,
    hook_endpoints::{self, HookEndpoint, HookMode, NewHookEndpoint},
    members::member_list,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    error::ApiError,
    extract::{Body, Id},
    identity::{ClientIp, Ident},
    live::meta_changed,
    state::AppState,
};

// ══ 管理 ══

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateEndpoint {
    /// 凭据模式：`bearer`（Authorization: Bearer mthk_…）或 `signature`（HMAC 签名头）。
    mode: String,
}

/// 对外的端点元数据。没有凭据。
fn endpoint_info(ep: &HookEndpoint, creator: Option<&str>) -> Value {
    json!({
        "endpointId": ep.id,
        "automationId": ep.automation_id,
        "mode": ep.mode.as_str(),
        "status": if ep.enabled { "enabled" } else { "disabled" },
        "version": ep.version,
        "fields": ep.fields,
        "retentionDays": ep.retention_days,
        "path": format!("/api/v1/public/hooks/{}", ep.id),
        "createdAt": ep.created_at,
        "rotatedAt": ep.rotated_at,
        "disabledAt": ep.disabled_at,
        "createdBy": { "id": ep.created_by, "name": creator },
    })
}

/// 端点只能挂在**已发布**、触发器是 `webhook_received` 的自动化下；输入字段与保留期取线上版本。
async fn published_hook_automation(
    st: &AppState,
    id: Uuid,
) -> Result<mt_core::automation::Automation, AppError> {
    let a = automations::get_live(&st.pools.meta, id).await?;
    if a.published_at.is_none() {
        return Err(AppError::new(
            ErrorCode::AutomationNotPublished,
            "先发布自动化，再建入站端点",
        ));
    }
    if a.trigger.kind() != TriggerType::WebhookReceived {
        return Err(invalid(
            "trigger",
            "只有「收到 Webhook」触发器的自动化才能建入站端点",
        ));
    }
    Ok(a)
}

/// 新凭据：Bearer 模式是 `mthk_` + 随机串（整串就是要发的 token）；签名模式是随机串当 HMAC 密钥。
/// 返回（要给调用方看一次的原文，库里的 SHA-256 摘要，签名模式加密后的密钥）。
fn new_credential(mode: HookMode) -> Result<(String, String, Option<String>), AppError> {
    let raw = mt_auth::random_token()?;
    let (shown, secret_enc) = match mode {
        HookMode::Bearer => (format!("{HOOK_TOKEN_PREFIX}{raw}"), None),
        HookMode::Signature => (raw.clone(), Some(mt_flow::models::seal_text(&raw)?)),
    };
    let hash = mt_auth::token_hash(&shown);
    Ok((shown, hash, secret_enc))
}

fn creator_name<'a>(
    ep: &HookEndpoint,
    members: &'a [mt_db::members::MemberRow],
) -> Option<&'a str> {
    members
        .iter()
        .find(|m| m.user_id == ep.created_by)
        .map(|m| m.name.as_str())
}

/// `POST /automations/{id}/hook-endpoint`：发布时生成端点 id 与独立凭据，凭据只在这一次响应里出现。
/// 已有端点（停用的）再 POST = 换一套凭据并重新启用。
pub async fn create(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(body): Body<CreateEndpoint>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mode = HookMode::parse(&body.mode)
        .ok_or_else(|| invalid("mode", "凭据模式只能是 bearer 或 signature"))?;
    let a = published_hook_automation(&st, id).await?;
    let (credential, credential_hash, secret_enc) = new_credential(mode)?;
    let (ep, _how) = hook_endpoints::create(
        &st.pools.meta,
        NewHookEndpoint {
            automation_id: a.id,
            base_id: a.base_id,
            mode,
            credential_hash,
            secret_enc,
            fields: a.trigger.hook_fields().to_vec(),
            retention_days: a
                .trigger
                .hook_retention_days()
                .unwrap_or(hook::DEFAULT_HOOK_RETENTION_DAYS),
            created_by: ident.user_id,
        },
        &a.name,
    )
    .await?;
    meta_changed(&st, &ident, Entity::Automation, "update", a.id).await;
    let mut out = endpoint_info(&ep, Some(&ident.name));
    out["credential"] = json!(credential);
    Ok((StatusCode::CREATED, Json(out)))
}

/// `GET /automations/{id}/hook-endpoint`：元数据（没有凭据）；还没建 → 404。
pub async fn get_one(
    State(st): State<AppState>,
    _ident: Ident,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    automations::get_live(&st.pools.meta, id).await?;
    let Some(ep) = hook_endpoints::by_automation(&st.pools.meta, id).await? else {
        return Err(not_found("入站端点").into());
    };
    let members = member_list(&st.pools.meta, DEFAULT_WORKSPACE_ID).await?;
    Ok(Json(endpoint_info(&ep, creator_name(&ep, &members))))
}

/// `POST /automations/{id}/hook-endpoint/rotate`：换凭据、版本 +1，旧凭据立即失效。停用的先重新启用（再 POST 建端点）。
pub async fn rotate(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let a = automations::get_live(&st.pools.meta, id).await?;
    let ep = hook_endpoints::by_automation(&st.pools.meta, id)
        .await?
        .ok_or_else(|| not_found("入站端点"))?;
    let (credential, credential_hash, secret_enc) = new_credential(ep.mode)?;
    let rotated = hook_endpoints::rotate(
        &st.pools.meta,
        ep.id,
        &credential_hash,
        secret_enc.as_deref(),
        &a.name,
    )
    .await?;
    meta_changed(&st, &ident, Entity::Automation, "update", a.id).await;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "endpointId": rotated.id,
            "version": rotated.version,
            "credential": credential,
        })),
    ))
}

/// `DELETE /automations/{id}/hook-endpoint`：停用（幂等）。摘要换成随机值、密钥清掉，之后再 POST 建端点才重新启用。
pub async fn disable(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let a = automations::get_live(&st.pools.meta, id).await?;
    let ep = hook_endpoints::by_automation(&st.pools.meta, id)
        .await?
        .ok_or_else(|| not_found("入站端点"))?;
    let replacement = mt_auth::token_hash(&mt_auth::random_token()?);
    hook_endpoints::disable(&st.pools.meta, ep.id, &replacement, &a.name).await?;
    meta_changed(&st, &ident, Entity::Automation, "update", a.id).await;
    Ok(StatusCode::NO_CONTENT)
}

// ══ 公开：收件 ══

/// 成功响应的壳：no-store（与公开链接一致，受理号与端点状态不进共享缓存）。
type NoStore = (
    StatusCode,
    [(header::HeaderName, &'static str); 1],
    Json<Value>,
);

fn accepted(v: Value) -> NoStore {
    (
        StatusCode::ACCEPTED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(v),
    )
}

/// 原始请求体（最多 [MAX_HOOK_BODY_BYTES]）：签名要算原始字节，JSON 解析放在验签之后。
pub struct RawBody(pub Vec<u8>);

impl FromRequest<AppState> for RawBody {
    type Rejection = ApiError;

    async fn from_request(req: Request, _state: &AppState) -> Result<Self, Self::Rejection> {
        let bytes = to_bytes(req.into_body(), MAX_HOOK_BODY_BYTES)
            .await
            .map_err(|e| {
                let over = std::error::Error::source(&e)
                    .is_some_and(|s| s.is::<http_body_util::LengthLimitError>());
                if over {
                    AppError::new(
                        ErrorCode::PayloadTooLarge,
                        format!("请求体超过 {} KB", MAX_HOOK_BODY_BYTES / 1024),
                    )
                } else {
                    AppError::new(ErrorCode::ValidationFailed, "读取请求体失败").with_source(e)
                }
            })?;
        Ok(RawBody(bytes.to_vec()))
    }
}

fn credential_invalid(reason: &str) -> AppError {
    AppError::new(ErrorCode::HookCredentialInvalid, "端点凭据无效")
        .with_details(json!({ "reason": reason }))
}

fn hook_closed() -> AppError {
    AppError::new(
        ErrorCode::HookClosed,
        "入站端点已停用或自动化已撤回，不再接收",
    )
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
}

/// 按端点的模式验凭据。Bearer 只认 `Authorization: Bearer mthk_…`（比摘要）；签名只认三个 `x-mt-*` 头
/// （时间窗 + HMAC-SHA256(密钥, 时间戳 ⏎ 事件号 ⏎ 原始字节)）。两种模式互不降级；Cookie / 个人令牌一律不看。
fn verify_credential(
    ep: &HookEndpoint,
    headers: &HeaderMap,
    raw: &[u8],
) -> Result<String, AppError> {
    match ep.mode {
        HookMode::Bearer => {
            let presented = header(headers, "authorization")
                .and_then(|v| v.split_once(' '))
                .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
                .map(|(_, token)| token.trim())
                .filter(|t| t.starts_with(HOOK_TOKEN_PREFIX))
                .ok_or_else(|| credential_invalid("missing"))?;
            let digest = mt_auth::token_hash(presented);
            if !webhook::constant_time_eq(digest.as_bytes(), ep.credential_hash.as_bytes()) {
                return Err(credential_invalid("mismatch"));
            }
            Ok(String::new())
        }
        HookMode::Signature => {
            let ts =
                header(headers, "x-mt-timestamp").ok_or_else(|| credential_invalid("missing"))?;
            let secs: i64 = ts
                .parse()
                .map_err(|_| credential_invalid("bad_timestamp"))?;
            if (Utc::now().timestamp() - secs).abs() > HOOK_TIMESTAMP_WINDOW_SECS {
                return Err(credential_invalid("timestamp_expired"));
            }
            let event =
                header(headers, "x-mt-event-id").ok_or_else(|| credential_invalid("missing"))?;
            let signature =
                header(headers, "x-mt-signature").ok_or_else(|| credential_invalid("missing"))?;
            // 停用的端点没有密钥；密钥解不开（实例换了 MT_MODEL_SECRET_KEY）也验不过。
            // 对外一律按凭据不对（401）处理，不暴露内部状态；解不开要留服务端日志给运维。
            let sealed = ep
                .secret_enc
                .as_deref()
                .ok_or_else(|| credential_invalid("mismatch"))?;
            let secret = mt_flow::models::open_text(sealed).map_err(|e| {
                tracing::error!(endpoint_id = %ep.id, error = %e, "入站端点的签名密钥解不开：MT_MODEL_SECRET_KEY 换过了？");
                credential_invalid("mismatch")
            })?;
            let input = hook::signature_input(ts, event, raw);
            if !webhook::verify_input(secret.as_bytes(), &input, signature) {
                return Err(credential_invalid("mismatch"));
            }
            Ok(event.to_string())
        }
    }
}

/// 端点此刻还接收吗：没停用、自动化还在、仍发布着、没停用、线上触发器仍是 `webhook_received`。
async fn ensure_open(st: &AppState, ep: &HookEndpoint) -> Result<(), AppError> {
    if !ep.enabled {
        return Err(hook_closed());
    }
    match automations::get_live(&st.pools.meta, ep.automation_id).await {
        Ok(a)
            if a.published_at.is_some()
                && a.active
                && a.trigger.kind() == TriggerType::WebhookReceived =>
        {
            Ok(())
        }
        Ok(_) => Err(hook_closed()),
        Err(e) if e.code == ErrorCode::ResourceNotFound => Err(hook_closed()),
        Err(e) => Err(e),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `POST /public/hooks/{endpointId}`：收一件，校验通过就入队一次运行。202 + 受理号；同一事件号同样内容重投
/// 返回原受理号（`duplicate: true`）；同号异内容 409。响应里不暴露任何运行内部数据。
pub async fn receive(
    State(st): State<AppState>,
    ClientIp(ip): ClientIp,
    Id(endpoint_id): Id,
    headers: HeaderMap,
    RawBody(raw): RawBody,
) -> Result<NoStore, ApiError> {
    let ep = hook_endpoints::get(&st.pools.meta, endpoint_id).await?;
    let signed_event = verify_credential(&ep, &headers, &raw)?;
    ensure_open(&st, &ep).await?;
    // 频率：同一来源对同一端点每分钟 120 次；验过凭据的每个请求都记，正文不合法也算
    let key = (ep.id.to_string(), ip.unwrap_or_default());
    if st.hook_throttle.blocked(&key) {
        return Err(AppError::new(ErrorCode::RateLimitExceeded, "请求太频繁，请稍后再试").into());
    }
    st.hook_throttle.record(key);

    let parsed: Value =
        serde_json::from_slice(&raw).map_err(|_| invalid("(body)", "正文不是合法的 JSON"))?;
    let Some(map) = parsed.as_object() else {
        return Err(invalid("(body)", "正文必须是 JSON 对象").into());
    };
    let Some(event_id) = map.get(EVENT_ID_KEY).and_then(Value::as_str) else {
        return Err(invalid("body.eventId", "缺少事件号 eventId（字符串）").into());
    };
    if !hook::event_id_ok(event_id) {
        return Err(invalid(
            "body.eventId",
            "事件号不能为空、不能超过 200 个字符、不能含控制字符",
        )
        .into());
    }
    // 签名头里的事件号必须与正文一致（签名覆盖的是正文原始字节 + 头里的事件号，两边不一致等于签的不是这件事）
    if ep.mode == HookMode::Signature && signed_event != event_id {
        return Err(credential_invalid("event_mismatch").into());
    }
    let mut body: Map<String, Value> = map.clone();
    body.remove(EVENT_ID_KEY);
    let input = hook::minimal_input(&ep.fields, &body)?;

    let receipt = hook_endpoints::receive(
        &st.pools.meta,
        &ep,
        event_id,
        &sha256_hex(&raw),
        Value::Object(input),
        Utc::now(),
    )
    .await
    .map_err(|e| {
        if e.code == ErrorCode::ResourceNotFound {
            hook_closed()
        } else {
            e
        }
    })?;
    Ok(accepted(json!({
        "receipt": receipt.receipt_no,
        "duplicate": receipt.duplicate,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t3_bearer_credential_hashes_full_token_and_signature_seals_secret() {
        // 与 settings 的单元测试同一做法：实例密钥只在测试进程里设
        unsafe {
            std::env::set_var(
                "MT_MODEL_SECRET_KEY",
                "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            );
        }
        let (shown, hash, sealed) = new_credential(HookMode::Bearer).unwrap();
        assert!(shown.starts_with(HOOK_TOKEN_PREFIX));
        assert_eq!(hash, mt_auth::token_hash(&shown));
        assert!(sealed.is_none());

        let (secret, hash, sealed) = new_credential(HookMode::Signature).unwrap();
        assert!(!secret.contains(HOOK_TOKEN_PREFIX));
        assert_eq!(hash, mt_auth::token_hash(&secret));
        let sealed = sealed.expect("签名模式加密存密钥");
        assert!(sealed.starts_with("enc1:") && !sealed.contains(&secret));
        assert_eq!(mt_flow::models::open_text(&sealed).unwrap(), secret);
    }
}
