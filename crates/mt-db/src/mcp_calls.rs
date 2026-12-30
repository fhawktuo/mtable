//! MCP 调用审计（方案 docs/LLM调用数据与日志方案.md §4.4）：每次经 MCP key 调一次工具一行。
//! 只记工具名与成败度量，不记参数值。保留期独立（默认 90 天），worker 清理。
use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use mt_core::error::AppError;
use mt_core::ids::new_id;

use crate::db_error;

/// 默认保留天数（MT_MCP_CALL_RETENTION_DAYS=0 表示永不清理）。
pub const DEFAULT_RETENTION_DAYS: i64 = 90;

/// 一次调用要写的内容。
pub struct NewCall {
    pub key_id: Uuid,
    pub base_id: Uuid,
    /// key 的创建人
    pub user_id: Uuid,
    pub tool: String,
    pub success: bool,
    /// 失败时的错误码
    pub code: Option<String>,
    pub ms: i32,
    /// 成功时应答体字节数
    pub result_bytes: Option<i32>,
}

/// 对外的一行。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Call {
    pub id: Uuid,
    #[serde(with = "mt_core::time::ts_ms")]
    pub created_at: DateTime<Utc>,
    pub tool: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub ms: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_bytes: Option<i32>,
}

/// 写一行。调用方负责把写失败降成 warn，不影响应答。
pub async fn insert(meta: &PgPool, c: &NewCall) -> Result<Uuid, AppError> {
    let id = new_id();
    sqlx::query(
        "INSERT INTO mt_meta.mcp_call (id, key_id, base_id, user_id, tool, status, code, ms, result_bytes) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(id)
    .bind(c.key_id)
    .bind(c.base_id)
    .bind(c.user_id)
    .bind(&c.tool)
    .bind(if c.success { "success" } else { "error" })
    .bind(c.code.as_deref())
    .bind(c.ms)
    .bind(c.result_bytes)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(id)
}

/// 一个 key 最近几次调用，新的在前（key 页展开看）。
pub async fn recent(meta: &PgPool, key_id: Uuid, limit: i64) -> Result<Vec<Call>, AppError> {
    let rows = sqlx::query(
        "SELECT id, created_at, tool, status, code, ms, result_bytes \
         FROM mt_meta.mcp_call WHERE key_id = $1 ORDER BY created_at DESC, id DESC LIMIT $2",
    )
    .bind(key_id)
    .bind(limit)
    .fetch_all(meta)
    .await
    .map_err(db_error)?;
    Ok(rows
        .iter()
        .map(|r| Call {
            id: r.get("id"),
            created_at: r.get("created_at"),
            tool: r.get("tool"),
            status: r.get("status"),
            code: r.get("code"),
            ms: r.get("ms"),
            result_bytes: r.get("result_bytes"),
        })
        .collect())
}

/// 删掉 before 之前的，一次最多 500 行（worker 每轮调）。
pub async fn prune(pool: &PgPool, before: DateTime<Utc>) -> Result<u64, AppError> {
    prune_with(pool, before, None).await
}

/// 带归档目标的清理（方案 §7）：有目标就先归档再删，写不进去这一批不删。
pub async fn prune_with(
    pool: &PgPool,
    before: DateTime<Utc>,
    archiver: Option<&dyn crate::audit::Archiver>,
) -> Result<u64, AppError> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let dead: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM mt_meta.mcp_call WHERE created_at < $1 \
         ORDER BY created_at LIMIT 500 FOR UPDATE SKIP LOCKED",
    )
    .bind(before)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let deleted = crate::audit::prune_rows(
        &mut tx,
        crate::audit::Chain::McpCall,
        "mt_meta.mcp_call",
        &dead,
        archiver,
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(deleted)
}
