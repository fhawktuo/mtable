//! 视图的增删排、表单分享、日历 / 甘特取数与看板（meta 池 + data 池）。
//!
//! 视图行本身在 `tables` 里读写；这里放 M2 新加的部分。view_share 使用运行时查询，避免编译时依赖新表。

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use mt_core::error::{AppError, ErrorCode};
use mt_core::events::{Event, EventsQuery, KanbanQuery, KanbanStack};
use mt_core::field::{FieldType, invalid};
use mt_core::meta::ViewConfig;
use mt_core::meta::{
    CreateView, DuplicateView, LockMode, View, ViewKind, ViewLock, ViewLockResponse, ViewOrder,
};
use mt_core::new_id;
use mt_core::query::{
    FilterGroup, FilterNode, Maybe, Param, RecordQuery, SelectSql, SortItem, compile_filter,
};
use mt_core::record::TableSchema;
use mt_core::scope::Scope;
use mt_core::stats::{Aggregate, GroupBy, GroupByOrId, GroupByParam, StatsQuery};
use mt_core::time;
use sqlx::postgres::PgPool;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::error::{db_error, not_found};
use crate::tables::ViewRow;

const COLS: &str = "v.id, v.table_id, v.type AS field_type, v.name, v.position, v.config, v.created_at, v.updated_at";
pub(crate) const LOCKED_VIEW_COLS: &str =
    "v.visible_roles, v.lock_mode, v.locked_by, v.locked_at, v.config_version";

/// View 配置与 V4 版本 / 锁状态由同一条 SELECT 读取，避免把旧 config 和新 configVersion 拼在一起。
#[derive(sqlx::FromRow)]
pub(crate) struct LockedViewRow {
    #[sqlx(flatten)]
    view: ViewRow,
    lock_mode: String,
    locked_by: Option<Uuid>,
    locked_at: Option<DateTime<Utc>>,
    config_version: i64,
}

impl LockedViewRow {
    pub(crate) fn into_view(self) -> Result<View, AppError> {
        let mut view = self.view.to_view()?;
        let mode = LockMode::parse(&self.lock_mode)
            .ok_or_else(|| AppError::internal(format!("不认识的锁定模式 {}", self.lock_mode)))?;
        view.lock = ViewLock {
            mode,
            locked_by: self.locked_by,
            locked_at: self.locked_at,
        };
        view.config_version = self.config_version;
        Ok(view)
    }
}

#[derive(sqlx::FromRow)]
struct SharedLockedViewRow {
    #[sqlx(flatten)]
    view: LockedViewRow,
    token: Option<String>,
}

impl SharedLockedViewRow {
    fn into_view(self) -> Result<View, AppError> {
        let mut v = self.view.into_view()?;
        v.share_token = self.token;
        Ok(v)
    }
}

/// 一张表的全部视图（带分享 token）。表详情里的 views 就是它。
pub async fn list_views(meta: &PgPool, table_id: Uuid) -> Result<Vec<View>, AppError> {
    let sql = format!(
        "SELECT {COLS}, {LOCKED_VIEW_COLS}, s.token FROM mt_meta.view_def v \
         LEFT JOIN mt_meta.view_share s ON s.view_id = v.id \
         WHERE v.table_id = $1 AND v.deleted_at IS NULL ORDER BY v.position ASC, v.id ASC"
    );
    let views: Vec<View> = sqlx::query_as::<_, SharedLockedViewRow>(&sql)
        .bind(table_id)
        .fetch_all(meta)
        .await
        .map_err(db_error)?
        .into_iter()
        .map(SharedLockedViewRow::into_view)
        .collect::<Result<Vec<View>, AppError>>()?;
    Ok(views)
}

/// 单个视图（带分享 token）。
pub async fn get_view(meta: &PgPool, view_id: Uuid) -> Result<View, AppError> {
    let sql = format!(
        "SELECT {COLS}, {LOCKED_VIEW_COLS}, s.token FROM mt_meta.view_def v \
         LEFT JOIN mt_meta.view_share s ON s.view_id = v.id \
         WHERE v.id = $1 AND v.deleted_at IS NULL"
    );
    let view = sqlx::query_as::<_, SharedLockedViewRow>(&sql)
        .bind(view_id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("视图"))?
        .into_view()?;
    Ok(view)
}

async fn next_position(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
) -> Result<i64, AppError> {
    let pos: Option<i64> = sqlx::query_scalar!(
        "SELECT COALESCE(MAX(position), 0) + 1024 FROM mt_meta.view_def WHERE table_id = $1 AND deleted_at IS NULL",
        table_id
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(pos.unwrap_or(0))
}

/// 建视图：配置在「这一类视图的默认值」上做顶层合并，再按类型校验（合同 §1.4）。
pub async fn create_view(
    meta: &PgPool,
    table_id: Uuid,
    user: Uuid,
    input: CreateView,
) -> Result<View, AppError> {
    create_view_scoped(meta, table_id, user, input, None).await
}

/// 同 [create_view]；`access` 是请求身份的权限（配成前置字段时扫环报错要按它遮住看不见的记录）。
pub async fn create_view_scoped(
    meta: &PgPool,
    table_id: Uuid,
    user: Uuid,
    input: CreateView,
    access: crate::links::Access<'_>,
) -> Result<View, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    sqlx::query_scalar!(
        "SELECT id FROM mt_meta.table_def WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
        table_id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("表"))?;
    let schema = crate::tables::load_schema_tx(&mut tx, table_id).await?;
    let (kind, name, config) = input.build(&schema)?;
    let now = time::now_ms();
    let view = View {
        id: new_id(),
        table_id,
        kind,
        name,
        position: next_position(&mut tx, table_id).await?,
        config,
        visible_roles: None,
        created_at: now,
        updated_at: now,
        // 新建的视图是协作中的、配置版本 1；锁定了的源复制出来的副本也不带锁（设计 07 #v4）
        lock: Default::default(),
        config_version: 1,
        share_token: None,
    };
    insert_view_tx(
        &mut tx,
        user,
        &view,
        serde_json::json!({ "name": view.name, "type": view.kind }),
        access,
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(view)
}

/// 事务内的后半段：写 view_def 行、表单附加项、前置字段扫环、审计。建视图与复制视图共用。
async fn insert_view_tx(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    view: &View,
    audit_after: serde_json::Value,
    access: crate::links::Access<'_>,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO mt_meta.view_def
           (id, table_id, type, name, position, config, visible_roles, created_by, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9)",
    )
    .bind(view.id)
    .bind(view.table_id)
    .bind(view.kind.as_str())
    .bind(&view.name)
    .bind(view.position)
    .bind(serde_json::to_value(&view.config).map_err(|e| AppError::internal(e.to_string()))?)
    .bind(view.visible_roles.as_ref().map(|roles| roles.iter().map(|r| r.as_str().to_string()).collect::<Vec<_>>()))
    .bind(user)
    .bind(view.created_at)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    apply_form_extras_tx(tx, view.id, view.table_id, &view.config).await?;
    // V2：建视图就把某个字段配成甘特前置字段，先扫既有边（和 patch_view 同一道闸）。
    if let Some(fid) = view.config.predecessor_field_id {
        crate::links::lock_dependency_tx(tx, view.table_id).await?;
        crate::links::scan_field_cycles_tx(tx, view.table_id, fid, access).await?;
    }
    crate::audit::log(
        tx,
        crate::audit::entry(crate::audit::action::CREATE, crate::audit::target::VIEW)
            .of(Some(view.id))
            .in_table(view.table_id)
            .named(view.name.clone())
            .after(audit_after),
    )
    .await
}

/// V3 同表复制（设计 07 #v3）：锁住源视图行与表行，按勾选的维度把源配置复制到这类视图的
/// 默认配置上；新 ID、新名称、排到同表最后。不继承 view_share（公开链接），不复制记录与历史。
pub async fn duplicate_view_scoped(
    meta: &PgPool,
    view_id: Uuid,
    user: Uuid,
    input: DuplicateView,
    access: crate::links::Access<'_>,
) -> Result<View, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let source = sqlx::query_as::<_, ViewRow>(
        "SELECT id, table_id, type AS field_type, name, position, config, visible_roles, created_at, updated_at
         FROM mt_meta.view_def WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(view_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("视图"))?;
    let table_id = source.table_id;
    sqlx::query_scalar!(
        "SELECT id FROM mt_meta.table_def WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
        table_id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("表"))?;
    let src = source.to_view()?;
    let (name, parts) = input.build(src.kind)?;
    let schema = crate::tables::load_schema_tx(&mut tx, table_id).await?;
    let config = ViewConfig::duplicate_from(src.kind, &src.config, &schema, &name, &parts)?;
    let now = time::now_ms();
    let view = View {
        id: new_id(),
        table_id,
        kind: src.kind,
        name,
        position: next_position(&mut tx, table_id).await?,
        config,
        visible_roles: src.visible_roles.clone(),
        created_at: now,
        updated_at: now,
        // 新建的视图是协作中的、配置版本 1；锁定了的源复制出来的副本也不带锁（设计 07 #v4）
        lock: Default::default(),
        config_version: 1,
        share_token: None,
    };
    insert_view_tx(
        &mut tx,
        user,
        &view,
        serde_json::json!({
            "name": view.name,
            "type": view.kind,
            "copiedFrom": src.id,
            "parts": parts,
        }),
        access,
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(view)
}

/// X2：表单视图写路径的额外一步——点名通知的成员必须是空间里账号正常的成员，
/// 品牌图绑定到这张表单（校验归属并写 form_view_id）。非表单视图什么都不做。
pub(crate) async fn apply_form_extras_tx(
    tx: &mut Transaction<'_, Postgres>,
    view_id: Uuid,
    table_id: Uuid,
    config: &mt_core::meta::ViewConfig,
) -> Result<(), AppError> {
    let Some(form) = &config.form else {
        return Ok(());
    };
    crate::auth::ensure_active_members_tx(tx, &form.notify_member_ids).await?;
    crate::files::bind_form_assets_tx(tx, view_id, table_id, form).await
}

/// 删视图。每张表至少留一个视图；分享 token 一并作废。
pub async fn delete_view(meta: &PgPool, view_id: Uuid) -> Result<(), AppError> {
    delete_view_by(meta, view_id, None).await
}

/// 同上，并记下是谁删的（回收站列表里显示「谁删的」）。
pub async fn delete_view_by(
    meta: &PgPool,
    view_id: Uuid,
    by: Option<Uuid>,
) -> Result<(), AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    // V4：锁着的视图删不了（同事务锁行）
    let state = lock_state_tx(&mut tx, view_id).await?;
    state.ensure_unlocked()?;
    let (table_id, view_name) = (state.table_id, state.name);
    let live: i64 = sqlx::query_scalar!(
        "SELECT COUNT(*) FROM mt_meta.view_def WHERE table_id = $1 AND deleted_at IS NULL",
        table_id
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?
    .unwrap_or(0);
    if live <= 1 {
        return Err(AppError::new(ErrorCode::LastView, "每张表至少保留一个视图"));
    }
    sqlx::query!("DELETE FROM mt_meta.view_share WHERE view_id = $1", view_id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    sqlx::query!(
        "UPDATE mt_meta.view_def SET deleted_at = $2, updated_at = $2, deleted_by = $3 WHERE id = $1",
        view_id,
        time::now_ms(),
        by
    )
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::DELETE, crate::audit::target::VIEW)
            .of(Some(view_id))
            .in_table(table_id)
            .named(view_name),
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

/// 调整视图顺序：必须恰好带上这张表的全部视图，按数组顺序重新编号。
pub async fn reorder_views(
    meta: &PgPool,
    table_id: Uuid,
    order: ViewOrder,
) -> Result<Vec<View>, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    sqlx::query_scalar!(
        "SELECT id FROM mt_meta.table_def WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
        table_id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("表"))?;
    let live: Vec<Uuid> = sqlx::query_scalar!(
        "SELECT id FROM mt_meta.view_def WHERE table_id = $1 AND deleted_at IS NULL",
        table_id
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let mut given = order.view_ids.clone();
    given.sort();
    let mut have = live.clone();
    have.sort();
    if given != have {
        return Err(invalid("viewIds", "必须恰好带上这张表的全部视图"));
    }
    // V4：锁定视图的位置不能动——它在新顺序里的下标必须等于现在的下标，其它视图怎么排都行
    ensure_locked_positions_tx(&mut tx, table_id, &order.view_ids).await?;
    let now = time::now_ms();
    for (i, id) in order.view_ids.iter().enumerate() {
        sqlx::query!(
            "UPDATE mt_meta.view_def SET position = $2, updated_at = $3 WHERE id = $1",
            id,
            (i as i64 + 1) * 1024,
            now
        )
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;
    list_views(meta, table_id).await
}

// ───────────── V4 视图锁定（合同 API-M2 §2.1.2）─────────────

const LOCK_COLS: &str = "id, table_id, name, lock_mode, locked_by, locked_at, config_version, visible_roles IS NOT NULL AS restricted";

/// 视图行的锁列。视图列表本身还是 8 列的宏查询，这几列单独补。
#[derive(Debug, sqlx::FromRow)]
pub struct LockRow {
    restricted: bool,
    pub id: Uuid,
    pub table_id: Uuid,
    pub name: String,
    pub lock_mode: String,
    pub locked_by: Option<Uuid>,
    pub locked_at: Option<DateTime<Utc>>,
    pub config_version: i64,
}

impl LockRow {
    fn lock(&self) -> Result<ViewLock, AppError> {
        let mode = LockMode::parse(&self.lock_mode)
            .ok_or_else(|| AppError::internal(format!("不认识的锁定模式 {}", self.lock_mode)))?;
        Ok(ViewLock {
            mode,
            locked_by: self.locked_by,
            locked_at: self.locked_at,
        })
    }
}

/// 写路径手里的锁状态：同一事务里 `FOR UPDATE` 读出来，再决定放不放。
#[derive(Debug, Clone)]
pub struct LockState {
    restricted: bool,
    pub table_id: Uuid,
    pub name: String,
    pub lock: ViewLock,
    pub config_version: i64,
}

impl LockState {
    /// 分享和收紧角色串行，以拿到行锁后的可见性为准。
    pub fn ensure_shareable(&self) -> Result<(), AppError> {
        self.ensure_unlocked()?;
        if self.restricted {
            return Err(invalid("visibleRoles", "受限视图不能创建公开链接"));
        }
        Ok(())
    }

    /// 锁着的视图谁都改不了（管理员也要先解锁）。
    pub fn ensure_unlocked(&self) -> Result<(), AppError> {
        if self.lock.is_locked() {
            Err(AppError::new(
                ErrorCode::ViewLocked,
                format!("视图「{}」已锁定，请先解锁再修改", self.name),
            ))
        } else {
            Ok(())
        }
    }

    /// 页面带来的版本不是当前版本 → 412：过期页面不能覆盖别人刚保存的配置。没带版本不拦。
    pub fn ensure_version(&self, expected: Option<i64>) -> Result<(), AppError> {
        if expected.is_some_and(|v| v != self.config_version) {
            Err(AppError::new(
                ErrorCode::VersionConflict,
                format!("视图「{}」的配置已被别人修改，请刷新后重试", self.name),
            ))
        } else {
            Ok(())
        }
    }
}

/// 同事务锁行读锁状态。视图不存在或已删 → 404。
pub async fn lock_state_tx(
    tx: &mut Transaction<'_, Postgres>,
    view_id: Uuid,
) -> Result<LockState, AppError> {
    lock_state_if_exists_tx(tx, view_id)
        .await?
        .ok_or_else(|| not_found("视图"))
}

/// 同上，但视图不存在或已删（在回收站）时返回 None：公开链接的撤销 / 轮换在视图删掉后仍要走通（S1），
/// 这时锁也不再保护它。
pub async fn lock_state_if_exists_tx(
    tx: &mut Transaction<'_, Postgres>,
    view_id: Uuid,
) -> Result<Option<LockState>, AppError> {
    let row = sqlx::query_as::<_, LockRow>(&format!(
        "SELECT {LOCK_COLS} FROM mt_meta.view_def WHERE id = $1 AND deleted_at IS NULL FOR UPDATE"
    ))
    .bind(view_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let lock = row.lock()?;
    Ok(Some(LockState {
        restricted: row.restricted,
        table_id: row.table_id,
        name: row.name,
        lock,
        config_version: row.config_version,
    }))
}

/// 重排时锁定视图的下标必须不变（移动也属于改配置，合同 API-M2 §2.1.2）。
async fn ensure_locked_positions_tx(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
    next: &[Uuid],
) -> Result<(), AppError> {
    let rows = sqlx::query_as::<_, LockRow>(&format!(
        "SELECT {LOCK_COLS} FROM mt_meta.view_def WHERE table_id = $1 AND deleted_at IS NULL \
         ORDER BY position ASC, id ASC FOR UPDATE"
    ))
    .bind(table_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    for (i, row) in rows.iter().enumerate() {
        if row.lock()?.is_locked() && next.get(i) != Some(&row.id) {
            return Err(AppError::new(
                ErrorCode::ViewLocked,
                format!("视图「{}」已锁定，不能移动；请先解锁再调整顺序", row.name),
            ));
        }
    }
    Ok(())
}

/// 锁定 / 解锁（管理员）。幂等：模式没变就什么都不写。变了就记审计并让配置版本 +1——
/// 还开着旧页面的人保存时会拿到 412，而不是把锁前的配置盖回去。
pub async fn lock_view(
    meta: &PgPool,
    view_id: Uuid,
    by: Uuid,
    mode: LockMode,
) -> Result<ViewLockResponse, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let state = lock_state_tx(&mut tx, view_id).await?;
    let lock = if state.lock.mode == mode {
        state.lock
    } else {
        let now = time::now_ms();
        let locked = mode == LockMode::Locked;
        let lock = ViewLock {
            mode,
            locked_by: locked.then_some(by),
            locked_at: locked.then_some(now),
        };
        sqlx::query(
            "UPDATE mt_meta.view_def SET lock_mode = $2, locked_by = $3, locked_at = $4, \
             config_version = config_version + 1, updated_at = $5 WHERE id = $1",
        )
        .bind(view_id)
        .bind(mode.as_str())
        .bind(lock.locked_by)
        .bind(lock.locked_at)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        crate::audit::log(
            &mut tx,
            crate::audit::entry(crate::audit::action::UPDATE, crate::audit::target::VIEW)
                .of(Some(view_id))
                .in_table(state.table_id)
                .in_view(view_id)
                .named(state.name.clone())
                .before(serde_json::json!({ "lock": state.lock }))
                .after(serde_json::json!({ "lock": lock })),
        )
        .await?;
        lock
    };
    tx.commit().await.map_err(db_error)?;
    Ok(ViewLockResponse::new(lock))
}

/// A3：原子更新可见角色并撤销可能绕过登录权限的表单 / 公开链接。
pub async fn set_view_visibility(
    meta: &PgPool,
    view_id: Uuid,
    visible_roles: Option<Vec<mt_core::role::Role>>,
    revoke_public: bool,
) -> Result<View, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let row = sqlx::query_as::<_, ViewRow>(
        "SELECT id, table_id, type AS field_type, name, position, config, visible_roles, created_at, updated_at
         FROM mt_meta.view_def WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(view_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("视图"))?;
    let current = row.to_view()?;

    let form_shared: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM mt_meta.view_share WHERE view_id = $1)")
            .bind(view_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    let public_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM mt_meta.public_share WHERE target_id = $1 AND revoked_at IS NULL
         AND (expires_at IS NULL OR expires_at > now()) ORDER BY id FOR UPDATE",
    )
    .bind(view_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let has_live_shares = form_shared || !public_ids.is_empty();
    if visible_roles.is_some() && has_live_shares && !revoke_public {
        let _ = tx.rollback().await;
        return Err(AppError::new(
            ErrorCode::ViewSharesActive,
            "收紧可见角色会关闭现有公开链接，请确认后重试",
        )
        .with_details(serde_json::json!({
            "formShare": form_shared,
            "publicLinkCount": public_ids.len(),
        })));
    }

    let mut roles = visible_roles;
    if let Some(list) = &mut roles {
        list.sort();
        list.dedup();
    }
    let changed = current.visible_roles != roles;
    let revoke = roles.is_some() && revoke_public && has_live_shares;
    if changed || revoke {
        let role_strings = roles.as_ref().map(|items| {
            items
                .iter()
                .map(|r| r.as_str().to_string())
                .collect::<Vec<_>>()
        });
        sqlx::query(
            "UPDATE mt_meta.view_def SET visible_roles = $2, updated_at = $3,
             config_version = config_version + 1 WHERE id = $1",
        )
        .bind(view_id)
        .bind(role_strings)
        .bind(time::now_ms())
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        if revoke {
            sqlx::query("DELETE FROM mt_meta.view_share WHERE view_id = $1")
                .bind(view_id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            sqlx::query(
                "UPDATE mt_meta.public_share SET revoked_at = now(), updated_at = now()
                 WHERE id = ANY($1) AND revoked_at IS NULL",
            )
            .bind(&public_ids)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        }
        crate::audit::log(
            &mut tx,
            crate::audit::entry(crate::audit::action::UPDATE, crate::audit::target::VIEW)
                .of(Some(view_id))
                .in_table(current.table_id)
                .in_view(view_id)
                .named(current.name.clone())
                .before(serde_json::json!({ "visibleRoles": current.visible_roles }))
                .after(serde_json::json!({
                    "visibleRoles": roles,
                    "revokedPublicShareIds": if revoke { public_ids } else { Vec::new() },
                    "revokedFormShare": revoke && form_shared,
                })),
        )
        .await?;
    }
    tx.commit().await.map_err(db_error)?;
    crate::tables::get_view(meta, view_id).await
}

// ───────────── 表单分享 ─────────────

fn new_token() -> String {
    Uuid::new_v4().simple().to_string()
}

async fn ensure_form(meta: &PgPool, view_id: Uuid) -> Result<View, AppError> {
    let view = crate::tables::get_view(meta, view_id).await?;
    if view.kind != ViewKind::Form {
        return Err(invalid("type", "只有表单视图能分享"));
    }
    if view.visible_roles.is_some() {
        return Err(invalid("visibleRoles", "受限视图不能创建公开表单分享"));
    }
    if let Some(mut group) = view.config.filter.clone() {
        let schema = crate::tables::load_schema(meta, view.table_id).await?;
        mt_core::query::resolve_user(&schema, &mut group, None)?;
        // 存量配置可能绕过了保存时的校验：分享 / 轮换前按当前表结构编译一遍，坏条件 400，而不是把读不出的筛选发出去
        let ctx = mt_core::query::QueryCtx {
            now: time::now_ms(),
            tz: chrono_tz::UTC,
        };
        let mut q = mt_core::query::SelectSql::default();
        let mut sql = String::new();
        mt_core::query::compile_filter(&schema, &group, &ctx, &mut q, &mut sql)?;
    }
    Ok(view)
}

/// 生成（或取回已有的）分享 token：幂等，重复调用不会让已发出去的链接失效。
pub async fn share(meta: &PgPool, view_id: Uuid) -> Result<String, AppError> {
    ensure_form(meta, view_id).await?;
    let mut tx = meta.begin().await.map_err(db_error)?;
    lock_state_tx(&mut tx, view_id).await?.ensure_shareable()?;
    sqlx::query(
        "INSERT INTO mt_meta.view_share (view_id, token) VALUES ($1, $2) \
         ON CONFLICT (view_id) DO NOTHING",
    )
    .bind(view_id)
    .bind(new_token())
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::SHARE, crate::audit::target::VIEW)
            .of(Some(view_id))
            .in_view(view_id)
            .after(serde_json::json!({ "shared": true })),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    token_of(meta, view_id)
        .await?
        .ok_or_else(|| AppError::internal("分享 token 写入后读不到"))
}

/// 轮换：旧链接立刻失效。
pub async fn rotate_share(meta: &PgPool, view_id: Uuid) -> Result<String, AppError> {
    ensure_form(meta, view_id).await?;
    let token = new_token();
    let mut tx = meta.begin().await.map_err(db_error)?;
    lock_state_tx(&mut tx, view_id).await?.ensure_shareable()?;
    sqlx::query(
        "INSERT INTO mt_meta.view_share (view_id, token) VALUES ($1, $2) \
         ON CONFLICT (view_id) DO UPDATE SET token = EXCLUDED.token, created_at = now()",
    )
    .bind(view_id)
    .bind(&token)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::SHARE, crate::audit::target::VIEW)
            .of(Some(view_id))
            .in_view(view_id)
            .after(serde_json::json!({ "rotated": true })),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(token)
}

/// 收回分享（幂等）。
pub async fn revoke_share(meta: &PgPool, view_id: Uuid) -> Result<(), AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    lock_state_tx(&mut tx, view_id).await?.ensure_unlocked()?;
    sqlx::query!("DELETE FROM mt_meta.view_share WHERE view_id = $1", view_id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::UNSHARE, crate::audit::target::VIEW)
            .of(Some(view_id))
            .in_view(view_id)
            .after(serde_json::json!({ "shared": false })),
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

async fn token_of(meta: &PgPool, view_id: Uuid) -> Result<Option<String>, AppError> {
    sqlx::query_scalar!(
        "SELECT token FROM mt_meta.view_share WHERE view_id = $1",
        view_id
    )
    .fetch_optional(meta)
    .await
    .map_err(db_error)
}

#[derive(sqlx::FromRow)]
struct PublicFormRow {
    #[sqlx(flatten)]
    view: ViewRow,
    table_name: String,
}

/// 公开表单：凭 token 取表单视图与它所属的表名。关闭或过期**照样返回**，由接口层决定怎么答。
pub async fn public_form_by_token(
    meta: &PgPool,
    token: &str,
) -> Result<Option<(View, String)>, AppError> {
    let sql = format!(
        "SELECT {COLS}, v.visible_roles, t.name AS table_name FROM mt_meta.view_share s \
         JOIN mt_meta.view_def v ON v.id = s.view_id AND v.deleted_at IS NULL \
         JOIN mt_meta.table_def t ON t.id = v.table_id AND t.deleted_at IS NULL \
         WHERE s.token = $1 AND v.visible_roles IS NULL"
    );
    sqlx::query_as::<_, PublicFormRow>(&sql)
        .bind(token)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?
        .map(|r| Ok((r.view.to_view()?, r.table_name)))
        .transpose()
}

// ───────────── 日历 / 甘特 ─────────────

/// 一个字段在记录上的 ISO 文本表达式（与存进去的规范文本一致）。
fn iso_expr(f: &mt_core::field::FieldDef) -> String {
    match f.ty {
        FieldType::CreatedAt => {
            "to_char(r.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')"
                .to_string()
        }
        FieldType::UpdatedAt => {
            "to_char(r.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')"
                .to_string()
        }
        _ => format!("NULLIF(r.data->>'{}', '')", f.key),
    }
}

/// 一个日期类字段「落在哪个本地日期上」的表达式：日期字段取前 10 位，日期时间按请求时区换算。
/// 返回 (表达式, 是否需要时区参数)。
fn local_date_expr(f: &mt_core::field::FieldDef) -> (String, bool) {
    match f.ty {
        FieldType::Date => (
            format!("NULLIF(substr(r.data->>'{}', 1, 10), '')", f.key),
            false,
        ),
        FieldType::DateTime => (
            format!(
                "to_char((NULLIF(r.data->>'{}', ''))::timestamptz AT TIME ZONE {{tz}}, 'YYYY-MM-DD')",
                f.key
            ),
            true,
        ),
        FieldType::CreatedAt | FieldType::UpdatedAt => {
            let col = if f.ty == FieldType::CreatedAt {
                "r.created_at"
            } else {
                "r.updated_at"
            };
            (
                format!("to_char({col} AT TIME ZONE {{tz}}', 'YYYY-MM-DD')"),
                true,
            )
        }
        _ => (
            format!("NULLIF(substr(r.data->>'{}', 1, 10), '')", f.key),
            false,
        ),
    }
}

/// 日期类字段才能当起止字段（建视图时校验过，这里只防元数据损坏）。
fn date_field<'a>(
    schema: &'a TableSchema,
    id: Option<Uuid>,
    key: &str,
) -> Result<Option<&'a mt_core::field::FieldDef>, AppError> {
    id.map(|id| {
        let f = schema.get(id).ok_or_else(|| invalid(key, "字段不存在"))?;
        if !matches!(
            f.ty,
            FieldType::Date | FieldType::DateTime | FieldType::CreatedAt | FieldType::UpdatedAt
        ) {
            return Err(invalid(key, "必须是日期类字段"));
        }
        Ok(f)
    })
    .transpose()
}

#[derive(sqlx::FromRow)]
struct EventRow {
    #[sqlx(flatten)]
    row: crate::records::RowDb,
    start: Option<String>,
    end: Option<String>,
    start_day: Option<String>,
    end_day: Option<String>,
}

async fn fetch_event_rows(
    data: &PgPool,
    sql: &str,
    params: &[Param],
) -> Result<Vec<EventRow>, AppError> {
    let mut query = sqlx::query_as::<_, EventRow>(sql);
    for p in params {
        query = crate::records::bind_scalar(query, p);
    }
    query.fetch_all(data).await.map_err(db_error)
}

fn record_value(record: &mt_core::record::Record, id: Uuid) -> &serde_json::Value {
    let key = id.to_string();
    record
        .derived
        .as_ref()
        .and_then(|d| d.get(&key))
        .or_else(|| record.data.get(&key))
        .unwrap_or(&serde_json::Value::Null)
}

/// 视图筛选与请求筛选合成 SQL 条件：请求给了（哪怕 null）就用请求的，否则用视图保存的；
/// 再叠加行级权限。没有条件时为 TRUE。
#[allow(clippy::too_many_arguments)]
async fn view_filter_clause(
    data: &PgPool,
    schema: &TableSchema,
    view: &View,
    filter: &Maybe<FilterGroup>,
    scope: &Scope,
    ctx: &mt_core::query::QueryCtx,
    sel: &mut SelectSql,
    table: &str,
) -> Result<(String, String), AppError> {
    let base_filter: Option<&FilterGroup> = match filter {
        Maybe::Skip => view.config.filter.as_ref(),
        Maybe::Set(f) => f.as_ref(),
    };
    let merged = scope.resolved_filter(schema, base_filter)?;
    let ids = crate::records::filter_formulas(schema, merged.as_ref());
    let mut sql = String::new();
    if let Some(f) = merged.as_ref() {
        compile_filter(&schema.query_schema(), f, ctx, sel, &mut sql)?;
    } else {
        sql.push_str("TRUE");
    }
    let values = if ids.is_empty() {
        None
    } else {
        Some(crate::records::materialize(data, schema, merged.as_ref(), &ids, ctx).await?)
    };
    let from = crate::records::query_source(sel, table, values.as_deref())?;
    Ok((from, sql))
}

/// 起止字段的四个取值表达式（参数占位符已绑进 sel）。
struct DayExprs {
    /// 开始的 ISO 文本（与存进去的规范文本一致）
    start: String,
    end: String,
    /// 开始 / 结束落在哪个日历日（YYYY-MM-DD 文本）
    start_day: String,
    end_day: String,
}

fn day_exprs(
    sel: &mut SelectSql,
    start_f: &mt_core::field::FieldDef,
    end_f: Option<&mt_core::field::FieldDef>,
    tz: Tz,
) -> DayExprs {
    let (start_day, start_needs_tz) = local_date_expr(start_f);
    let (end_day, end_needs_tz) = match end_f {
        Some(f) => local_date_expr(f),
        None => ("NULL".to_string(), false),
    };
    let tz_param = if start_needs_tz || end_needs_tz {
        Some(sel.bind(Param::Text(tz.name().to_string())))
    } else {
        None
    };
    let plug = |expr: &str| match &tz_param {
        Some(p) => expr.replace("{tz}", p),
        None => expr.replace(" AT TIME ZONE {tz}", ""),
    };
    DayExprs {
        start_day: plug(&start_day),
        end_day: plug(&end_day),
        start: iso_expr(start_f),
        end: end_f.map(iso_expr).unwrap_or_else(|| "NULL".to_string()),
    }
}

/// 一页记录里每条的前置 id 列表（前置字段的值是 uuid 数组）；没有前置的不进结果。
fn predecessors_of(
    records: &[mt_core::record::Record],
    pf: &mt_core::field::FieldDef,
) -> Vec<(Uuid, Vec<Uuid>)> {
    records
        .iter()
        .filter_map(|record| {
            let ids: Vec<Uuid> = record_value(record, pf.id)
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().and_then(|s| Uuid::parse_str(s).ok()))
                        .collect()
                })
                .unwrap_or_default();
            (!ids.is_empty()).then_some((record.id, ids))
        })
        .collect()
}

/// 一段时间里落在日历 / 甘特上的事件。
pub async fn events(
    data: &PgPool,
    schema: &TableSchema,
    view: &View,
    q: &EventsQuery,
    default_tz: Tz,
) -> Result<(Vec<Event>, bool), AppError> {
    events_in(data, schema, view, q, default_tz, &Scope::all()).await
}

/// 保留仅取事件的调用方式。
pub async fn events_in(
    data: &PgPool,
    schema: &TableSchema,
    view: &View,
    q: &EventsQuery,
    default_tz: Tz,
    scope: &Scope,
) -> Result<(Vec<Event>, bool), AppError> {
    let result = events_data_in(data, schema, view, q, default_tz, scope).await?;
    Ok((result.events, result.truncated))
}

/// 事件和按日统计使用同一筛选、时区与权限范围。统计覆盖所有匹配记录。
pub async fn events_data_in(
    data: &PgPool,
    schema: &TableSchema,
    view: &View,
    q: &EventsQuery,
    default_tz: Tz,
    scope: &Scope,
) -> Result<mt_core::events::EventsResult, AppError> {
    use mt_core::events::{EventTitlePart, EventsResult};
    use mt_core::meta::DailySummaryFn;

    let visible = scope.visible_schema(schema);
    let schema = &visible;
    if scope.no_rows {
        return Ok(EventsResult::default());
    }
    let (from, to) = q.range()?;
    let limit = q.limit()?;
    let tz = q.tz(default_tz)?;
    let start_f = date_field(schema, view.config.start_field_id, "config.startFieldId")?
        .ok_or_else(|| invalid("config.startFieldId", "日历 / 甘特视图必须指定开始字段"))?;
    let end_f = date_field(schema, view.config.end_field_id, "config.endFieldId")?;
    let all_day = start_f.ty == FieldType::Date;
    let title_ids = view.config.title_field_ids.as_deref().unwrap_or(&[]);
    let title_fields: Vec<_> = if title_ids.is_empty() {
        view.config
            .display_field_id
            .or_else(|| schema.primary().map(|f| f.id))
            .and_then(|id| schema.get(id))
            .into_iter()
            .collect()
    } else {
        title_ids.iter().filter_map(|id| schema.get(*id)).collect()
    };
    let separator = view.config.title_separator.as_deref().unwrap_or(" · ");
    let summaries = if view.kind == ViewKind::Calendar {
        view.config.daily_summaries.as_deref().unwrap_or(&[])
    } else {
        &[]
    };

    let mut sel = SelectSql::default();
    let table_param = sel.bind(Param::Text(schema.table_id.to_string()));
    let ctx = mt_core::query::QueryCtx {
        now: time::now_ms(),
        tz,
    };
    let (source, filter_clause) = view_filter_clause(
        data,
        schema,
        view,
        &q.filter,
        scope,
        &ctx,
        &mut sel,
        &table_param,
    )
    .await?;
    let filter_clause = filter_clause.as_str();
    let DayExprs {
        start,
        end,
        start_day,
        end_day,
    } = day_exprs(&mut sel, start_f, end_f, tz);
    let from_p = sel.bind(Param::Text(from.to_string()));
    let to_p = sel.bind(Param::Text(to.to_string()));
    let base_sql = format!(
        "SELECT r.id, r.table_id, r.version, r.data, r.position, r.created_by, r.created_at, \
         r.updated_by, r.updated_at, ({start}) AS start, ({end}) AS end, \
         ({start_day}) AS start_day, ({end_day}) AS end_day \
         FROM {source} \
         WHERE r.table_id = {table_param}::uuid AND r.deleted_at IS NULL \
           AND ({filter_clause}) AND ({start_day}) <= {to_p} \
           AND GREATEST(COALESCE(({end_day}), ({start_day})), ({start_day})) >= {from_p}"
    );
    let sql = format!(
        "{base_sql} ORDER BY ({start}) ASC NULLS LAST, r.id ASC LIMIT {}",
        limit + 1
    );
    let mut rows = fetch_event_rows(data, &sql, &sel.params).await?;
    let truncated = rows.len() as u64 > limit;
    rows.truncate(limit as usize);
    let mut records = rows
        .iter()
        .map(|r| crate::records::decode_row(schema, &r.row))
        .collect::<Result<Vec<_>, _>>()?;
    if title_fields.iter().any(|f| f.ty.is_derived()) {
        crate::rollup::attach(data, schema, &mut records, tz, ctx.now).await?;
    }
    // V2 依赖：前置字段必须是本表多条单向 link 且对当前身份可见；否则当没配（隐藏的东西连 ID 都不给）。
    let pred_field = crate::links::predecessor_field(view, schema);
    let preds_of: Vec<(Uuid, Vec<Uuid>)> = pred_field
        .map(|pf| predecessors_of(&records, pf))
        .unwrap_or_default();
    let events: Vec<Event> = rows
        .into_iter()
        .zip(records)
        .map(|(r, record)| {
            let parts: Vec<_> = title_fields
                .iter()
                .map(|f| EventTitlePart {
                    field_id: f.id,
                    value: record_value(&record, f.id).clone(),
                })
                .collect();
            let title = title_fields
                .iter()
                .zip(&parts)
                .map(|(f, part)| {
                    if f.ty == FieldType::Link
                        && !part.value.is_null()
                        && part.value.as_array().is_some_and(|a| !a.is_empty())
                    {
                        "关联记录".to_string()
                    } else if matches!(f.ty, FieldType::Rollup | FieldType::ConditionalRollup)
                        && part.value.as_array().is_some_and(|a| !a.is_empty())
                    {
                        "查找引用".to_string()
                    } else {
                        mt_core::webhook::display_text(Some(f), &part.value)
                    }
                })
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(separator);
            Event {
                record_id: r.row.id,
                version: r.row.version,
                start: r.start.unwrap_or_default(),
                end: r.end,
                all_day,
                title,
                title_parts: parts,
            }
        })
        .collect();
    let (dependencies, conflicts) = dependency_lines(
        data, schema, pred_field, &preds_of, &events, start_f, end_f, tz, scope,
    )
    .await?;

    let mut daily_summaries = std::collections::BTreeMap::new();
    if !summaries.is_empty() {
        // 每批按主键读取，避免事件显示上限影响统计。每项保留和与非空数。
        let mut buckets: std::collections::BTreeMap<chrono::NaiveDate, Vec<(f64, u64)>> =
            std::collections::BTreeMap::new();
        let needs_derived = summaries
            .iter()
            .filter_map(|s| s.field_id.and_then(|id| schema.get(id)))
            .any(|f| f.ty.is_derived());
        let mut cursor: Option<Uuid> = None;
        loop {
            let after = cursor
                .map(|id| format!(" AND r.id > '{id}'::uuid"))
                .unwrap_or_default();
            let sql = format!("{base_sql}{after} ORDER BY r.id ASC LIMIT 500");
            let batch = fetch_event_rows(data, &sql, &sel.params).await?;
            if batch.is_empty() {
                break;
            }
            cursor = batch.last().map(|r| r.row.id);
            let mut records = batch
                .iter()
                .map(|r| crate::records::decode_row(schema, &r.row))
                .collect::<Result<Vec<_>, _>>()?;
            if needs_derived {
                crate::rollup::attach(data, schema, &mut records, tz, ctx.now).await?;
            }
            for (row, record) in batch.iter().zip(&records) {
                let Some(start) = row.start_day.as_deref().and_then(time::parse_date) else {
                    continue;
                };
                let end = row
                    .end_day
                    .as_deref()
                    .and_then(time::parse_date)
                    .unwrap_or(start)
                    .max(start);
                let mut day = start.max(from);
                let end = end.min(to);
                while day <= end {
                    let bucket = buckets
                        .entry(day)
                        .or_insert_with(|| vec![(0.0, 0); summaries.len()]);
                    for (acc, summary) in bucket.iter_mut().zip(summaries) {
                        match summary.func {
                            DailySummaryFn::Count => acc.1 += 1,
                            DailySummaryFn::Sum | DailySummaryFn::Avg => {
                                if let Some(n) = summary
                                    .field_id
                                    .filter(|id| schema.get(*id).is_some())
                                    .and_then(|id| record_value(record, id).as_f64())
                                {
                                    acc.0 += n;
                                    acc.1 += 1;
                                }
                            }
                        }
                    }
                    let Some(next) = day.succ_opt() else { break };
                    day = next;
                }
            }
            if batch.len() < 500 {
                break;
            }
        }
        for (day, bucket) in buckets {
            let values = bucket
                .into_iter()
                .zip(summaries)
                .map(|((sum, count), summary)| {
                    if summary.field_id.is_some_and(|id| schema.get(id).is_none()) {
                        return None;
                    }
                    match summary.func {
                        DailySummaryFn::Count => Some(count as f64),
                        DailySummaryFn::Sum => Some(sum),
                        DailySummaryFn::Avg => {
                            if count > 0 {
                                Some(sum / count as f64)
                            } else {
                                None
                            }
                        }
                    }
                })
                .collect();
            daily_summaries.insert(day.to_string(), values);
        }
    }
    Ok(EventsResult {
        events,
        truncated,
        daily_summaries,
        dependencies,
        conflicts,
    })
}

/// 「这一页之外」的记录取日期用的 SQL：`{ids}` 处填 uuid 字面量列表，参数占位符复用取数那次的
/// （table / 筛选 / 时区），调用方按原顺序再绑一遍。
/// V2 甘特整表依赖（合同 §2.6 `POST /views/:id/dependencies`）：不走日期窗口，按视图筛选（可再
/// 叠加请求的 filter）取一页记录——与甘特条形用的是同一集合。连线 / 冲突规则同 [dependency_lines]：
/// 前置不在这一页（被筛掉、超过条数上限）但授权可见 → truncated "from"；不可见 → 整条不给。
pub async fn dependencies_in(
    data: &PgPool,
    schema: &TableSchema,
    view: &View,
    q: &mt_core::events::DependenciesQuery,
    default_tz: Tz,
    scope: &Scope,
) -> Result<mt_core::events::DependenciesResult, AppError> {
    use mt_core::events::{DependenciesResult, Event};

    let visible = scope.visible_schema(schema);
    let schema = &visible;
    let empty = || mt_core::events::DependenciesResult {
        // 没配、对当前身份不可见、或整表无行权限：fieldId 也不给（与 GET /views 经 visible_schema
        // 置 null 同一口径，隐藏字段的 id 不泄漏）
        field_id: None,
        ..Default::default()
    };
    if scope.no_rows {
        return Ok(empty());
    }
    // 没配前置字段（或对当前身份不可见）：连记录都不用取
    let Some(pf) = crate::links::predecessor_field(view, schema) else {
        return Ok(empty());
    };
    let limit = q.limit()?;
    let tz = q.tz(default_tz)?;
    let start_f = date_field(schema, view.config.start_field_id, "config.startFieldId")?
        .ok_or_else(|| invalid("config.startFieldId", "甘特视图必须指定开始字段"))?;
    let end_f = date_field(schema, view.config.end_field_id, "config.endFieldId")?;
    let all_day = start_f.ty == FieldType::Date;

    let mut sel = SelectSql::default();
    let table_param = sel.bind(Param::Text(schema.table_id.to_string()));
    let ctx = mt_core::query::QueryCtx {
        now: time::now_ms(),
        tz,
    };
    let (source, filter_clause) = view_filter_clause(
        data,
        schema,
        view,
        &q.filter,
        scope,
        &ctx,
        &mut sel,
        &table_param,
    )
    .await?;
    let start = iso_expr(start_f);
    let end = end_f.map(iso_expr).unwrap_or_else(|| "NULL".to_string());
    let sql = format!(
        "SELECT r.id, ({start}) AS start, ({end}) AS end, \
         COALESCE(r.data->'{}', '[]'::jsonb) AS preds \
         FROM {source} \
         WHERE r.table_id = {table_param}::uuid AND r.deleted_at IS NULL AND ({filter_clause}) \
         ORDER BY ({start}) ASC NULLS LAST, r.id ASC LIMIT {}",
        pf.key,
        limit + 1
    );
    let mut query =
        sqlx::query_as::<_, (Uuid, Option<String>, Option<String>, serde_json::Value)>(&sql);
    for p in &sel.params {
        query = crate::records::bind_scalar(query, p);
    }
    let mut rows: Vec<(Uuid, Option<String>, Option<String>, serde_json::Value)> =
        query.fetch_all(data).await.map_err(db_error)?;
    let truncated = rows.len() as u64 > limit;
    rows.truncate(limit as usize);
    // 连线只需要每条的起止文本和前置列表；标题这里用不上
    let events: Vec<Event> = rows
        .iter()
        .map(|(id, start, end, _)| Event {
            record_id: *id,
            version: 0,
            start: start.clone().unwrap_or_default(),
            end: end.clone(),
            all_day,
            title: String::new(),
            title_parts: Vec::new(),
        })
        .collect();
    let preds_of: Vec<(Uuid, Vec<Uuid>)> = rows
        .iter()
        .filter_map(|(id, _, _, preds)| {
            let ids: Vec<Uuid> = preds
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().and_then(|s| Uuid::parse_str(s).ok()))
                        .collect()
                })
                .unwrap_or_default();
            (!ids.is_empty()).then_some((*id, ids))
        })
        .collect();
    let (dependencies, conflicts) = dependency_lines(
        data,
        schema,
        Some(pf),
        &preds_of,
        &events,
        start_f,
        end_f,
        tz,
        scope,
    )
    .await?;
    Ok(DependenciesResult {
        field_id: Some(pf.id),
        dependencies,
        conflicts,
        truncated,
    })
}

/// V2 依赖连线与冲突（合同 §2.5 dependencies / conflicts）。规则：
/// - 两端都在这次窗口的事件里 → 完整连线；
/// - 前置在窗口外（或被条数上限截掉、没有日期）但授权可见 → `truncated: "from"`，只给前端画到边缘；
/// - 前置不可见 → 整条不返回，名称与 ID 都不暴露；
/// - 冲突只在两端日期齐全时比较；按日历日算，不改任何日期。
#[allow(clippy::too_many_arguments, reason = "都是上面取数已经算好的上下文")]
async fn dependency_lines(
    data: &PgPool,
    schema: &TableSchema,
    pred_field: Option<&mt_core::field::FieldDef>,
    preds_of: &[(Uuid, Vec<Uuid>)],
    events: &[Event],
    start_f: &mt_core::field::FieldDef,
    end_f: Option<&mt_core::field::FieldDef>,
    tz: Tz,
    scope: &Scope,
) -> Result<
    (
        Vec<mt_core::events::DependencyEdge>,
        Vec<mt_core::events::DependencyConflict>,
    ),
    AppError,
> {
    use mt_core::dependency::{DependencyKind, TaskDates, anchor_date, conflict_of};
    use mt_core::events::{DependencyConflict, DependencyEdge};
    use std::collections::{HashMap, HashSet};

    let Some(pf) = pred_field.filter(|_| !preds_of.is_empty()) else {
        return Ok((Vec::new(), Vec::new()));
    };
    let by_id: HashMap<Uuid, &Event> = events.iter().map(|e| (e.record_id, e)).collect();
    let outside: Vec<Uuid> = preds_of
        .iter()
        .flat_map(|(_, preds)| preds.iter().copied())
        .filter(|id| !by_id.contains_key(id))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let visible = crate::records::visible_ids(data, schema, &outside, scope, tz).await?;
    let dates_of = |start: Option<&str>, end: Option<&str>| TaskDates {
        start: start.and_then(|v| anchor_date(v, start_f.ty == FieldType::Date, tz)),
        end: end_f
            .zip(end)
            .and_then(|(f, v)| anchor_date(v, f.ty == FieldType::Date, tz)),
    };
    let mut outside_dates: HashMap<Uuid, TaskDates> = HashMap::new();
    if !visible.is_empty() {
        // 仅回查权限允许的前置项。独立绑定表和记录集合，避免混入窗口与视图过滤参数。
        let sql = format!(
            "SELECT r.id, ({}), ({}) FROM mt_data.record r
             WHERE r.table_id = $1 AND r.deleted_at IS NULL AND r.id = ANY($2)",
            iso_expr(start_f),
            end_f
                .map(iso_expr)
                .unwrap_or_else(|| "NULL::text".to_string())
        );
        let rows = sqlx::query_as::<_, (Uuid, Option<String>, Option<String>)>(&sql)
            .bind(schema.table_id)
            .bind(visible.iter().copied().collect::<Vec<_>>())
            .fetch_all(data)
            .await
            .map_err(db_error)?;
        for (id, start, end) in rows {
            outside_dates.insert(id, dates_of(start.as_deref(), end.as_deref()));
        }
    }
    let mut attrs: HashMap<(Uuid, Uuid), (DependencyKind, i32)> = HashMap::new();
    let rows: Vec<(Uuid, Uuid, String, i32)> = sqlx::query_as(
        "SELECT from_record_id, to_record_id, kind, lag_days FROM mt_data.dependency_edge \
         WHERE field_id = $1 AND to_record_id = ANY($2)",
    )
    .bind(pf.id)
    .bind(preds_of.iter().map(|(succ, _)| *succ).collect::<Vec<_>>())
    .fetch_all(data)
    .await
    .map_err(db_error)?;
    attrs.extend(
        rows.into_iter()
            .map(|(f, t, k, l)| ((f, t), (DependencyKind::parse(&k).unwrap_or_default(), l))),
    );
    let mut dependencies = Vec::new();
    let mut conflicts = Vec::new();
    for (succ, preds) in preds_of {
        let Some(se) = by_id.get(succ) else {
            continue;
        };
        let succ_dates = dates_of(Some(&se.start), se.end.as_deref());
        for pred in preds {
            let (pred_dates, truncated) = match by_id.get(pred) {
                Some(pe) => (dates_of(Some(&pe.start), pe.end.as_deref()), None),
                None if visible.contains(pred) => (
                    outside_dates.get(pred).copied().unwrap_or(TaskDates {
                        start: None,
                        end: None,
                    }),
                    Some("from".to_string()),
                ),
                None => continue,
            };
            let (kind, lag_days) = attrs.get(&(*pred, *succ)).copied().unwrap_or_default();
            let edge = DependencyEdge {
                field_id: pf.id,
                from_record_id: *pred,
                to_record_id: *succ,
                kind,
                lag_days,
                truncated,
            };
            if let Some(c) = conflict_of(kind, lag_days, pred_dates, succ_dates) {
                conflicts.push(DependencyConflict::from_edge(&edge, c));
            }
            dependencies.push(edge);
        }
    }
    dependencies.sort_by_key(|e| (e.to_record_id, e.from_record_id));
    Ok((dependencies, conflicts))
}

// ───────────── 看板 ─────────────

/// 看板：先算分组统计（列底），再逐列取一页记录。
pub async fn kanban(
    data: &PgPool,
    schema: &TableSchema,
    view: &View,
    q: &KanbanQuery,
    default_tz: Tz,
) -> Result<Vec<KanbanStack>, AppError> {
    kanban_in(data, schema, view, q, default_tz, &Scope::all()).await
}

/// 带权限范围的看板：规则同 [crate::records::search_in] 与 [crate::stats::stats_in]；
/// 「一行都看不见」直接空。
pub async fn kanban_in(
    data: &PgPool,
    schema: &TableSchema,
    view: &View,
    q: &KanbanQuery,
    default_tz: Tz,
    scope: &Scope,
) -> Result<Vec<KanbanStack>, AppError> {
    if scope.no_rows {
        return Ok(Vec::new());
    }
    let group_id = view
        .config
        .group_field_id
        .ok_or_else(|| invalid("config.groupFieldId", "看板视图必须指定分组字段"))?;
    let per_stack = q.limit()?;
    let aggregates: Vec<Aggregate> = match (view.config.stack_field_id, view.config.stack_fn) {
        (Some(field_id), Some(func)) => vec![Aggregate { field_id, func }],
        _ => Vec::new(),
    };
    let has_stack_agg = !aggregates.is_empty();
    let groups = crate::stats::stats_in(
        data,
        schema,
        &StatsQuery {
            aggregates,
            group_by: vec![GroupByOrId(GroupBy {
                order: None,
                field_id: group_id,
                granularity: None,
            })],
            filter: q.filter.clone(),
            time_zone: q.time_zone.clone(),
        },
        view.config.filter.clone(),
        default_tz,
        scope,
    )
    .await?;

    let base = match &q.filter {
        Maybe::Skip => view.config.filter.as_ref(),
        Maybe::Set(f) => f.as_ref(),
    };
    let mut out = Vec::with_capacity(groups.len());
    for g in groups {
        // 空列由客户端折叠，保留每个选项，方便就地展开和新增。
        if q.page.as_ref().is_some_and(|page| page.key != g.key) {
            continue;
        }
        let mut stack = KanbanStack {
            key: g.key,
            value: g.value,
            label: g.label,
            color: g.color,
            count: g.count,
            filter: g.filter,
            values: has_stack_agg.then_some(g.values),
            records: Vec::new(),
            next_cursor: None,
        };
        // 首屏空列已由统计补齐。显式续页即使筛选后列为空，也要校验原游标。
        if stack.count > 0 || q.page.is_some() {
            let predicate = stack.filter.clone().map(|rule| FilterGroup {
                children: vec![FilterNode::Rule(rule)],
                ..Default::default()
            });
            let filter = FilterGroup::intersect([base.cloned(), predicate]);
            let sort: Vec<SortItem> = view.config.sort.clone();
            let page = crate::records::search_in(
                data,
                schema,
                &RecordQuery {
                    filter: Maybe::Set(filter),
                    sort: Maybe::Set(Some(sort)),
                    limit: Some(per_stack),
                    cursor: q.page.as_ref().map(|page| page.cursor.clone()),
                    time_zone: q.time_zone.clone(),
                    group_by: GroupByParam::none(),
                },
                None,
                Vec::new(),
                default_tz,
                scope,
            )
            .await?;
            stack.records = page.records;
            stack.next_cursor = page.next_cursor;
        }
        out.push(stack);
    }
    Ok(out)
}
