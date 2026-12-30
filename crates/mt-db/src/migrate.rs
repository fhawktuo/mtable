//! 迁移：文件在仓库根 `migrations/`，编译期嵌进二进制（部署不需要带目录）。
//!
//! 迁移必须在 **ddl 池**上跑（`statement_timeout` 不设限，单条迁移自己做 `SET LOCAL`）。
//! sqlx 把版本记在 `public._sqlx_migrations`；元数据在 `mt_meta` schema。

use mt_core::error::{AppError, ErrorCode};

use crate::error::db_error;
use sqlx::PgPool;
use sqlx::migrate::Migrator;
use uuid::Uuid;

static MIGRATOR: Migrator = sqlx::migrate!("../../migrations");

pub async fn run(ddl: &PgPool) -> Result<(), AppError> {
    MIGRATOR
        .run(ddl)
        .await
        .map_err(|e| AppError::new(ErrorCode::MigrationFailed, "数据库迁移失败").with_source(e))
}

/// 首次启动写入实例行；幂等、并发安全（`instance` 是单行表）。返回实例 ID。
pub async fn ensure_instance(meta: &PgPool, app_version: &str) -> Result<Uuid, AppError> {
    let inserted = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO mt_meta.instance (instance_id, app_version) VALUES ($1, $2) \
         ON CONFLICT (singleton) DO NOTHING RETURNING instance_id",
    )
    .bind(mt_core::new_id())
    .bind(app_version)
    .fetch_optional(meta)
    .await
    .map_err(db_error)?;
    if let Some(id) = inserted {
        return Ok(id);
    }
    sqlx::query_scalar("SELECT instance_id FROM mt_meta.instance")
        .fetch_one(meta)
        .await
        .map_err(db_error)
}
