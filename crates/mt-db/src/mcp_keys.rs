//! MCP key 的仓储（合同 docs/API-M6.md §1.2、§1.3、§1.8）。
//!
//! 与个人令牌（`crate::auth` 里的 api_token）同一套路：库里只存 SHA-256 摘要，
//! 明文只在创建时出现一次。区别只有一个：**每个 key 绑死一个 Base**。

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use mt_core::error::AppError;
use mt_core::ids::new_id;
use mt_core::role::Role;

use crate::db_error;

/// 一个 Base 最多几个未撤销的 key（合同 §0.3）。
pub const MAX_KEYS_PER_BASE: i64 = 20;

/// 对外的 key 形状。**没有** token 与 token_hash。
#[derive(Debug, Clone)]
pub struct McpKey {
    pub id: Uuid,
    pub base_id: Uuid,
    pub name: String,
    pub scopes: Vec<String>,
    pub created_by: Uuid,
    pub created_by_name: String,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub expires_at: DateTime<Utc>,
    /// 撤销之后不再能被认证；列表里仍要看得到
    pub revoked_at: Option<DateTime<Utc>>,
}

pub struct NewMcpKey {
    pub base_id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub token_hash: String,
    pub scopes: Vec<String>,
    pub expires_at: DateTime<Utc>,
}

const COLS: &str = concat!(
    "k.id, k.base_id, k.name, k.scopes, k.user_id, k.created_at, k.last_used_at, k.expires_at, ",
    "k.revoked_at, ",
    "u.name AS user_name"
);

fn row_key(r: &sqlx::postgres::PgRow) -> McpKey {
    McpKey {
        id: r.get("id"),
        base_id: r.get("base_id"),
        name: r.get("name"),
        scopes: r.get("scopes"),
        created_by: r.get("user_id"),
        created_by_name: r.get("user_name"),
        created_at: r.get("created_at"),
        last_used_at: r.get("last_used_at"),
        expires_at: r.get("expires_at"),
        revoked_at: r.get("revoked_at"),
    }
}

/// 建一个 key。一个 Base 的未撤销 key 到上限了 → 409 MCP_KEY_LIMIT。
///
/// 用咨询锁把「数一数」和「插一条」圈在一起：两个请求同时建时不会一起越过上限。
pub async fn create(meta: &PgPool, k: NewMcpKey) -> Result<McpKey, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("mcp_key:{}", k.base_id))
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.mcp_token WHERE base_id = $1 AND revoked_at IS NULL",
    )
    .bind(k.base_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    if live >= MAX_KEYS_PER_BASE {
        return Err(AppError::new(
            mt_core::error::ErrorCode::McpKeyLimit,
            format!("这个数据空间已有 {live} 个密钥，最多 {MAX_KEYS_PER_BASE} 个"),
        )
        .with_details(serde_json::json!({ "limit": MAX_KEYS_PER_BASE, "live": live })));
    }
    let id = new_id();
    sqlx::query(concat!(
        "INSERT INTO mt_meta.mcp_token (id, base_id, user_id, name, token_hash, scopes, expires_at) ",
        "VALUES ($1, $2, $3, $4, $5, $6, $7)"
    ))
    .bind(id)
    .bind(k.base_id)
    .bind(k.user_id)
    .bind(&k.name)
    .bind(&k.token_hash)
    .bind(&k.scopes)
    .bind(k.expires_at)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::CREATE, crate::audit::target::MCP_KEY)
            .base(Some(k.base_id))
            .of(Some(id))
            .named(k.name.clone())
            .after(serde_json::json!({ "name": k.name, "scopes": k.scopes })),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    let sql = format!(
        "SELECT {COLS} FROM mt_meta.mcp_token k JOIN mt_meta.app_user u ON u.id = k.user_id WHERE k.id = $1"
    );
    let row = sqlx::query(&sql)
        .bind(id)
        .fetch_one(meta)
        .await
        .map_err(db_error)?;
    Ok(row_key(&row))
}

/// 一个 Base 的 key（含已撤销、已过期，前端要显示它们的状态）。
pub async fn list(meta: &PgPool, base_id: Uuid) -> Result<Vec<McpKey>, AppError> {
    let sql = format!(
        "SELECT {COLS} FROM mt_meta.mcp_token k JOIN mt_meta.app_user u ON u.id = k.user_id \
         WHERE k.base_id = $1 ORDER BY k.created_at DESC, k.id"
    );
    let rows = sqlx::query(&sql)
        .bind(base_id)
        .fetch_all(meta)
        .await
        .map_err(db_error)?;
    Ok(rows.iter().map(row_key).collect())
}

/// 撤销。撤销后再拿它调 /mcp 就是 401。
pub async fn revoke(meta: &PgPool, id: Uuid) -> Result<bool, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let done = sqlx::query(
        "UPDATE mt_meta.mcp_token SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL",
    )
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    if done.rows_affected() > 0 {
        crate::audit::log(
            &mut tx,
            crate::audit::entry(crate::audit::action::REVOKE, crate::audit::target::MCP_KEY)
                .of(Some(id)),
        )
        .await?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(done.rows_affected() > 0)
}

/// 按 id 取（撤销前要判断权限：创建人或 admin）。
pub async fn get(meta: &PgPool, id: Uuid) -> Result<McpKey, AppError> {
    let sql = format!(
        "SELECT {COLS} FROM mt_meta.mcp_token k JOIN mt_meta.app_user u ON u.id = k.user_id WHERE k.id = $1"
    );
    let row = sqlx::query(&sql)
        .bind(id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?
        .ok_or_else(|| crate::error::not_found("MCP key"))?;
    Ok(row_key(&row))
}

/// 认证时用：按摘要找到有效 key，带出创建人（能力上限看它）与 Base 是否还在。
#[derive(Debug, Clone)]
pub struct LoadedKey {
    pub key: McpKey,
    /// 账号被停用 = false
    pub active: bool,
    /// None = 有账号但不是这个空间的成员
    pub role: Option<Role>,
    /// Base 进了回收站 = false（此时 key 一律 401）
    pub base_alive: bool,
}

pub async fn load(
    meta: &PgPool,
    workspace_id: Uuid,
    token_hash: &str,
) -> Result<Option<LoadedKey>, AppError> {
    let sql = format!(
        "SELECT {COLS}, u.status, u.deleted_at, b.deleted_at AS base_deleted_at, m.role \
         FROM mt_meta.mcp_token k \
         JOIN mt_meta.app_user u ON u.id = k.user_id \
         JOIN mt_meta.base b ON b.id = k.base_id \
         LEFT JOIN mt_meta.workspace_member m ON m.user_id = k.user_id AND m.workspace_id = $2 \
         WHERE k.token_hash = $1 AND k.revoked_at IS NULL AND k.expires_at > now()"
    );
    let row = sqlx::query(&sql)
        .bind(token_hash)
        .bind(workspace_id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?;
    Ok(row.map(|r| {
        let status: String = r.get("status");
        let deleted: Option<DateTime<Utc>> = r.get("deleted_at");
        let base_deleted: Option<DateTime<Utc>> = r.get("base_deleted_at");
        LoadedKey {
            key: row_key(&r),
            active: status != "disabled" && deleted.is_none(),
            role: crate::auth::role_col(&r),
            base_alive: base_deleted.is_none(),
        }
    }))
}

/// 用了一下（最多 5 分钟记一次）。
pub async fn touch(meta: &PgPool, id: Uuid) -> Result<(), AppError> {
    sqlx::query(concat!(
        "UPDATE mt_meta.mcp_token SET last_used_at = now() ",
        "WHERE id = $1 AND (last_used_at IS NULL OR last_used_at < now() - interval '5 minutes')"
    ))
    .bind(id)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(())
}
