//! MCP key 的管理接口（合同 docs/API-M6.md §1.3）：都在 Base 设置里，**只认登录会话**。
//!
//! 三个接口：列、建（明文只出现这一次）、撤销。能力上限 = min(创建人当前角色, editor)，
//! 再被 scopes 砍一刀——这两件事在认证时算，不在这里存。

use axum::{Json, extract::State, http::StatusCode};
use chrono::{DateTime, Utc};
use mt_core::error::{AppError, ErrorCode};
use mt_core::role::Role;
use mt_db::mcp_keys::{self, McpKey, NewMcpKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::{TOKEN_MAX_LIFE, check_name};
use crate::error::ApiError;
use crate::extract::{Body, Id};
use crate::identity::Ident;
use crate::state::AppState;

/// 对外形状：**没有** token / token_hash。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyOut {
    pub id: Uuid,
    pub base_id: Uuid,
    pub name: String,
    pub scopes: Vec<String>,
    pub created_by: CreatedBy,
    #[serde(with = "mt_core::time::ts_ms")]
    pub created_at: DateTime<Utc>,
    #[serde(
        with = "mt_core::time::ts_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_used_at: Option<DateTime<Utc>>,
    #[serde(with = "mt_core::time::ts_ms")]
    pub expires_at: DateTime<Utc>,
    /// 撤销时间；没有 = 还能用
    #[serde(
        with = "mt_core::time::ts_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub revoked_at: Option<DateTime<Utc>>,
    /// 建的时候才有：明文只出现这一次。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedBy {
    pub id: Uuid,
    pub name: String,
}

impl KeyOut {
    fn of(k: McpKey, token: Option<String>) -> Self {
        Self {
            id: k.id,
            base_id: k.base_id,
            name: k.name,
            scopes: k.scopes,
            created_by: CreatedBy {
                id: k.created_by,
                name: k.created_by_name,
            },
            created_at: k.created_at,
            last_used_at: k.last_used_at,
            expires_at: k.expires_at,
            revoked_at: k.revoked_at,
            token,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyList {
    pub items: Vec<KeyOut>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeyIn {
    pub name: String,
    pub scopes: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

pub async fn list(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(base_id): Id,
) -> Result<Json<KeyList>, ApiError> {
    require_editor(&st, &ident, base_id).await?;
    let rows = mcp_keys::list(&st.pools.meta, base_id).await?;
    Ok(Json(KeyList {
        items: rows.into_iter().map(|k| KeyOut::of(k, None)).collect(),
    }))
}

pub async fn create(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(base_id): Id,
    Body(body): Body<KeyIn>,
) -> Result<(StatusCode, Json<KeyOut>), ApiError> {
    require_editor(&st, &ident, base_id).await?;
    check_name(&body.name)?;
    // 与个人令牌同一套规矩：只认 [read] 或 [read, write]
    let mut scopes: Vec<String> = body
        .scopes
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s == "read" || s == "write")
        .collect();
    scopes.sort();
    scopes.dedup();
    let scopes = match scopes.join(",").as_str() {
        "read" | "read,write" => scopes,
        _ => {
            return Err(ApiError(mt_core::field::invalid(
                "scopes",
                "只能是 [\"read\"] 或 [\"read\", \"write\"]",
            )));
        }
    };
    let now = Utc::now();
    let expires_at = body
        .expires_at
        .filter(|t| *t > now && *t <= now + TOKEN_MAX_LIFE)
        .ok_or_else(|| {
            ApiError(AppError::new(
                ErrorCode::TokenExpiryRequired,
                "必须填过期时间：晚于现在、且不超过一年",
            ))
        })?;
    let raw = format!("{}{}", crate::mcp::KEY_PREFIX, mt_auth::random_token()?);
    let key = mcp_keys::create(
        &st.pools.meta,
        NewMcpKey {
            base_id,
            user_id: ident.user_id,
            name: body.name.trim().to_string(),
            token_hash: mt_auth::token_hash(&raw),
            scopes,
            expires_at,
        },
    )
    .await?;
    Ok((StatusCode::CREATED, Json(KeyOut::of(key, Some(raw)))))
}

/// 一个 key 最近 20 次调用（方案 §4.4「key 页最近调用」）：时间、工具、成败、耗时。
/// 看的权限与列表一致（登录会话 + editor）。
pub async fn calls(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let key = mcp_keys::get(&st.pools.meta, id).await?;
    require_editor(&st, &ident, key.base_id).await?;
    let rows = mt_db::mcp_calls::recent(&st.pools.meta, id, RECENT_CALLS).await?;
    Ok(Json(json!({ "items": rows })))
}

/// 撤销：创建人或 admin。撤销立刻生效（下一次调用就 401）。
pub async fn revoke(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let key = mcp_keys::get(&st.pools.meta, id).await?;
    require_editor(&st, &ident, key.base_id).await?;
    let is_admin = ident.effective_role().is_some_and(|r| r >= Role::Admin);
    if key.created_by != ident.user_id && !is_admin {
        return Err(ApiError(AppError::new(
            ErrorCode::Forbidden,
            "只有创建人或管理员能撤销这个 key",
        )));
    }
    mcp_keys::revoke(&st.pools.meta, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// 只认登录会话 + 至少 editor（合同 §1.3：不能让一个令牌再发一个 key）。
async fn require_editor(
    st: &AppState,
    ident: &crate::identity::Identity,
    base_id: Uuid,
) -> Result<(), ApiError> {
    if !matches!(ident.via, crate::identity::Via::Session { .. }) {
        return Err(ApiError(AppError::new(
            ErrorCode::Forbidden,
            "管理 MCP key 只认登录会话，不接受令牌",
        )));
    }
    if !ident.effective_role().is_some_and(|r| r >= Role::Editor) {
        return Err(ApiError(AppError::new(
            ErrorCode::Forbidden,
            "需要 editor 权限",
        )));
    }
    // Base 不存在 / 已删 → 404（与其它接口一致）
    mt_db::bases::get(&st.pools.meta, base_id).await?;
    Ok(())
}

/// key 页展开一个 key 看几条最近调用
pub const RECENT_CALLS: i64 = 20;

/// 建 key 时前端要知道的上限（Base 设置里显示「最多 20 个」）。
pub fn limits_json() -> serde_json::Value {
    json!({
        "maxPerBase": mcp_keys::MAX_KEYS_PER_BASE,
        "maxLifeDays": TOKEN_MAX_LIFE.num_days(),
    })
}
