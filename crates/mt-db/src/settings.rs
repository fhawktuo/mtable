//! 系统设置（合同 docs/API-M9.md §1）：单行 JSON 文档的读写。
//!
//! 文档的形状、默认值与校验在 mt-core（`Settings`）；这里只管存取、乐观锁和首次导入，不看内容。
//! 改完由接口层发 [notify_changed]，各实例的 LISTEN 收到后重载自己那份配置。

use chrono::{DateTime, Utc};
use mt_core::error::{AppError, ErrorCode};
use mt_core::live::Signal;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::{db_error, live::notify};

/// 库里那一份设置。
#[derive(Debug, Clone)]
pub struct AppSetting {
    pub doc: Value,
    pub version: i64,
    /// 首次从环境变量导入时为空。
    pub updated_by: Option<Uuid>,
    pub updated_at: DateTime<Utc>,
}

type Row = (Value, i64, Option<Uuid>, DateTime<Utc>);

const COLS: &str = "doc, version, updated_by, updated_at";

fn from_row((doc, version, updated_by, updated_at): Row) -> AppSetting {
    AppSetting {
        doc,
        version,
        updated_by,
        updated_at,
    }
}

/// 还没设置过 → None。
pub async fn get(meta: &PgPool) -> Result<Option<AppSetting>, AppError> {
    sqlx::query_as::<_, Row>(&format!(
        "SELECT {COLS} FROM mt_meta.app_setting WHERE id = 1"
    ))
    .fetch_optional(meta)
    .await
    .map_err(db_error)
    .map(|r| r.map(from_row))
}

/// 修改记录里的一行（合同 API-M9 §1.5）。
#[derive(Debug, Clone)]
pub struct SettingLog {
    pub version: i64,
    pub changed_paths: Vec<String>,
    pub updated_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

type LogRow = (i64, Vec<String>, Option<Uuid>, DateTime<Utc>);

/// 最近的修改记录（新的在前）。
pub async fn log(meta: &PgPool, limit: i64) -> Result<Vec<SettingLog>, AppError> {
    sqlx::query_as::<_, LogRow>(
        "SELECT version, changed_paths, updated_by, created_at \
         FROM mt_meta.app_setting_log ORDER BY version DESC LIMIT $1",
    )
    .bind(limit.clamp(1, 500))
    .fetch_all(meta)
    .await
    .map_err(db_error)
    .map(|rows| {
        rows.into_iter()
            .map(
                |(version, changed_paths, updated_by, created_at)| SettingLog {
                    version,
                    changed_paths,
                    updated_by,
                    created_at,
                },
            )
            .collect()
    })
}

/// 写入新文档。`expected_version` 给了就必须等于当前版本（还没有行时算 0），否则 412，
/// `details.current` 带现在的版本；成功返回新行（版本 +1）。同一事务里记一行修改记录。
pub async fn put(
    meta: &PgPool,
    doc: Value,
    expected_version: Option<i64>,
    updated_by: Option<Uuid>,
    changed_paths: &[String],
) -> Result<AppSetting, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    if changed_paths
        .iter()
        .any(|p| p == "storage" || p.starts_with("storage."))
    {
        crate::jobs::lock_storage_idle(&mut tx).await?;
    }
    // 先锁行再比版本：否则「读版本 → 校验 → 写」之间会被别人插队
    let current: Option<i64> =
        sqlx::query_scalar("SELECT version FROM mt_meta.app_setting WHERE id = 1 FOR UPDATE")
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
    let current = current.unwrap_or(0);
    if let Some(_stale) = expected_version.filter(|e| *e != current) {
        return Err(
            AppError::new(ErrorCode::VersionConflict, "设置已被别人修改，请刷新后重试")
                .with_details(serde_json::json!({ "current": current })),
        );
    }
    let row: Row = sqlx::query_as(&format!(
        "INSERT INTO mt_meta.app_setting (id, doc, version, updated_by) VALUES (1, $1, 1, $2) \
         ON CONFLICT (id) DO UPDATE SET doc = EXCLUDED.doc, version = mt_meta.app_setting.version + 1, \
         updated_by = EXCLUDED.updated_by, updated_at = date_trunc('milliseconds', now()) \
         RETURNING {COLS}"
    ))
    .bind(&doc)
    .bind(updated_by)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "INSERT INTO mt_meta.app_setting_log (version, changed_paths, updated_by) VALUES ($1, $2, $3)",
    )
    .bind(row.1)
    .bind(changed_paths)
    .bind(updated_by)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(from_row(row))
}

/// 升级后首次启动：还没有行就把环境变量导入的文档写进去（版本 1、无修改人）。
/// 已有行 → Ok(None)，一个字节都不碰。返回 Ok(Some) 表示这次真的写入了。
pub async fn bootstrap(meta: &PgPool, doc: Value) -> Result<Option<AppSetting>, AppError> {
    sqlx::query_as::<_, Row>(&format!(
        "INSERT INTO mt_meta.app_setting (id, doc, version) VALUES (1, $1, 1) \
         ON CONFLICT (id) DO NOTHING RETURNING {COLS}"
    ))
    .bind(&doc)
    .fetch_optional(meta)
    .await
    .map_err(db_error)
    .map(|r| r.map(from_row))
}

/// 通知所有实例（含自己）重载配置。
pub async fn notify_changed(meta: &PgPool, version: i64) {
    notify(meta, &Signal::Settings { version }).await;
}
