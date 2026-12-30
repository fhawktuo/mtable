//! Base 的元数据读写（meta 池）。删除是软删：Base 连同它的表、字段、视图一起标记。

use chrono::{DateTime, Utc};
use mt_core::error::AppError;
use mt_core::meta::{Base, CreateBase, PatchBase};
use mt_core::new_id;
use mt_core::query::Maybe;
use mt_core::time;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{db_error, duplicate, not_found};

#[derive(Debug, sqlx::FromRow)]
pub struct BaseRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub name: String,
    pub icon: String,
    pub color: String,
    pub position: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<BaseRow> for Base {
    fn from(r: BaseRow) -> Self {
        Self {
            id: r.id,
            name: r.name,
            icon: r.icon,
            color: r.color,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}

/// 空间下的 Base，按侧栏里的顺序。
pub async fn list(meta: &PgPool, workspace_id: Uuid) -> Result<Vec<Base>, AppError> {
    let rows = sqlx::query_as!(
        BaseRow,
        "SELECT id, workspace_id, name, icon, color, position, created_at, updated_at
         FROM mt_meta.base WHERE workspace_id = $1 AND deleted_at IS NULL
         ORDER BY position ASC, id ASC",
        workspace_id
    )
    .fetch_all(meta)
    .await
    .map_err(db_error)?;
    Ok(rows.into_iter().map(Base::from).collect())
}

/// 一个 Base 属于哪个空间（自动化以创建者身份跑之前要查它在哪个空间，合同 API-M4 §0.2）。
pub async fn workspace_of(meta: &PgPool, id: Uuid) -> Result<Option<Uuid>, AppError> {
    sqlx::query_scalar("SELECT workspace_id FROM mt_meta.base WHERE id = $1 AND deleted_at IS NULL")
        .bind(id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)
}

pub async fn get(meta: &PgPool, id: Uuid) -> Result<Base, AppError> {
    sqlx::query_as!(
        BaseRow,
        "SELECT id, workspace_id, name, icon, color, position, created_at, updated_at
         FROM mt_meta.base WHERE id = $1 AND deleted_at IS NULL",
        id
    )
    .fetch_optional(meta)
    .await
    .map_err(db_error)?
    .map(Base::from)
    .ok_or_else(|| not_found("数据空间"))
}

pub async fn create(
    meta: &PgPool,
    workspace_id: Uuid,
    user: Uuid,
    input: CreateBase,
) -> Result<Base, AppError> {
    let input = input.validate()?;
    let id = new_id();
    let now = time::now_ms();
    let icon = input.icon.unwrap_or_default();
    let color = input.color.unwrap_or_default();
    let mut tx = meta.begin().await.map_err(db_error)?;
    duplicate(
        "name",
        "同一工作空间内的数据空间不能重名",
        sqlx::query!(
            "INSERT INTO mt_meta.base
               (id, workspace_id, name, icon, color, position, created_by, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, 1024, $6, $7, $7)",
            id,
            workspace_id,
            input.name,
            icon,
            color,
            user,
            now
        )
        .execute(&mut *tx)
        .await
        .map(|_| ()),
    )?;
    crate::audit::log(
        &mut tx,
        crate::audit::AuditEntry::new(crate::audit::action::CREATE, crate::audit::target::BASE)
            .base(Some(id))
            .of(Some(id))
            .named(input.name.clone())
            .after(serde_json::json!({ "name": input.name, "icon": icon, "color": color })),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    get(meta, id).await
}

/// 部分更新。先 `FOR UPDATE` 读旧值再合并：否则两个并发 PATCH 各改一个键，后写的会把先写的盖回去。
pub async fn patch(meta: &PgPool, id: Uuid, patch: PatchBase) -> Result<Base, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let current = sqlx::query_as!(
        BaseRow,
        "SELECT id, workspace_id, name, icon, color, position, created_at, updated_at
         FROM mt_meta.base WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
        id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("数据空间"))?;
    // 操作日志只记动了的键：先看 patch 动了哪些，再算新值
    let touched = [
        ("name", !matches!(patch.name, Maybe::Skip)),
        ("icon", !matches!(patch.icon, Maybe::Skip)),
        ("color", !matches!(patch.color, Maybe::Skip)),
    ];
    let (old_name, old_icon, old_color) = (
        current.name.clone(),
        current.icon.clone(),
        current.color.clone(),
    );
    let (name, icon, color) = patch.apply(&current.into())?;
    let now = time::now_ms();
    let (mut before, mut after) = (serde_json::Map::new(), serde_json::Map::new());
    for (key, touched, old, new) in [
        (touched[0].0, touched[0].1, old_name, name.clone()),
        (touched[1].0, touched[1].1, old_icon, icon.clone()),
        (touched[2].0, touched[2].1, old_color, color.clone()),
    ] {
        if touched {
            before.insert(key.into(), serde_json::json!(old));
            after.insert(key.into(), serde_json::json!(new));
        }
    }
    duplicate(
        "name",
        "同一工作空间内的数据空间不能重名",
        sqlx::query!(
            "UPDATE mt_meta.base SET name = $2, icon = $3, color = $4, updated_at = $5 WHERE id = $1",
            id,
            name,
            icon,
            color,
            now
        )
        .execute(&mut *tx)
        .await
        .map(|_| ()),
    )?;
    crate::audit::log(
        &mut tx,
        crate::audit::AuditEntry::new(crate::audit::action::UPDATE, crate::audit::target::BASE)
            .base(Some(id))
            .of(Some(id))
            .named(name)
            .before(serde_json::Value::Object(before))
            .after(serde_json::Value::Object(after)),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    get(meta, id).await
}

/// 软删 Base 及其全部表、字段、视图、仪表盘（回收站见 `trash`）。
pub async fn delete(meta: &PgPool, id: Uuid) -> Result<(), AppError> {
    delete_by(meta, id, None).await
}

/// 同上，并记下是谁删的（回收站列表里显示「谁删的」）。
pub async fn delete_by(meta: &PgPool, id: Uuid, by: Option<Uuid>) -> Result<(), AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let locked = sqlx::query!(
        "SELECT id, name FROM mt_meta.base WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
        id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let Some(locked) = locked else {
        return Err(not_found("数据空间"));
    };
    let now = time::now_ms();
    sqlx::query!(
        "UPDATE mt_meta.field SET deleted_at = $2, updated_at = $2
         WHERE deleted_at IS NULL
           AND table_id IN (SELECT id FROM mt_meta.table_def WHERE base_id = $1)",
        id,
        now
    )
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query!(
        "UPDATE mt_meta.view_def SET deleted_at = $2, updated_at = $2
         WHERE deleted_at IS NULL
           AND table_id IN (SELECT id FROM mt_meta.table_def WHERE base_id = $1)",
        id,
        now
    )
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query!(
        "UPDATE mt_meta.table_def SET deleted_at = $2, updated_at = $2
         WHERE base_id = $1 AND deleted_at IS NULL",
        id,
        now
    )
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    // 这个 Base 下的自动化一起软删
    crate::automations::soft_delete_by_base(&mut tx, id, now).await?;
    sqlx::query!(
        "UPDATE mt_meta.base SET deleted_at = $2, updated_at = $2, deleted_by = $3 WHERE id = $1",
        id,
        now,
        by
    )
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    // 仪表盘与组件跟着走（同一个事务）
    crate::dashboards::soft_delete_by_base(&mut tx, id, now).await?;
    crate::audit::log(
        &mut tx,
        crate::audit::AuditEntry::new(crate::audit::action::DELETE, crate::audit::target::BASE)
            .base(Some(id))
            .of(Some(id))
            .named(locked.name),
    )
    .await?;
    tx.commit().await.map_err(db_error)
}
