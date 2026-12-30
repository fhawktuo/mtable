//! S1 视图公开链接（表 `mt_meta.public_share`，合同 docs/API-M11.md）。
//!
//! 这里只做存取；谁能发、范围怎么算、响应怎么裁在 mt-api。审计与业务同一事务：创建 / 轮换 / 撤销都记
//! 链接 id、版本与操作，**不记 token 原文与密码**。

//! 新表使用运行时查询，避免编译时依赖新表。

use chrono::{DateTime, Utc};
use mt_core::error::AppError;
use mt_core::field::invalid;
use mt_core::query::FilterGroup;
use mt_core::scope::Scope;
use sqlx::postgres::PgPool;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::error::{db_error, not_found};

const COLS: &str = "id, kind, target_id, created_by, field_ids, filter, scope, token_hash, password_hash, expires_at, revoked_at, version, created_at, updated_at, definition";

#[derive(Debug, Clone)]
pub struct PublicShare {
    pub definition: Option<serde_json::Value>,
    pub id: Uuid,
    /// 目前只有 `view`。
    pub kind: String,
    /// 视图 id。
    pub target_id: Uuid,
    /// 发布人：之后每次访客请求都重验这个人此刻的权限。
    pub created_by: Uuid,
    pub field_ids: Vec<Uuid>,
    /// 发布时视图保存的筛选快照。
    pub filter: Option<FilterGroup>,
    /// 发布人的范围快照。
    pub scope: Scope,
    pub token_hash: String,
    pub password_hash: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub version: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl PublicShare {
    /// 现在是否仍可用（未撤销、未到期）。
    pub fn is_live(&self, now: DateTime<Utc>) -> bool {
        self.revoked_at.is_none() && self.expires_at.is_none_or(|t| t > now)
    }
}

pub struct NewPublicShare {
    pub target_id: Uuid,
    pub created_by: Uuid,
    pub field_ids: Vec<Uuid>,
    pub filter: Option<FilterGroup>,
    pub scope: Scope,
    pub token_hash: String,
    pub password_hash: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct Row {
    definition: Option<serde_json::Value>,
    id: Uuid,
    kind: String,
    target_id: Uuid,
    created_by: Uuid,
    field_ids: serde_json::Value,
    filter: Option<serde_json::Value>,
    scope: Option<serde_json::Value>,
    token_hash: String,
    password_hash: Option<String>,
    expires_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
    version: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl TryFrom<Row> for PublicShare {
    type Error = AppError;

    fn try_from(r: Row) -> Result<Self, AppError> {
        let field_ids = serde_json::from_value(r.field_ids)
            .map_err(|_| AppError::internal("公开链接的 field_ids 不是字段 id 数组"))?;
        let filter = match r.filter {
            Some(v) if !v.is_null() => Some(
                serde_json::from_value(v)
                    .map_err(|_| AppError::internal("公开链接的筛选快照解析失败"))?,
            ),
            _ => None,
        };
        let scope = match r.scope {
            Some(v) if !v.is_null() => serde_json::from_value(v)
                .map_err(|_| AppError::internal("公开链接的范围快照解析失败"))?,
            _ => Scope::all(),
        };
        Ok(Self {
            id: r.id,
            kind: r.kind,
            definition: r.definition,
            target_id: r.target_id,
            created_by: r.created_by,
            field_ids,
            filter,
            scope,
            token_hash: r.token_hash,
            password_hash: r.password_hash,
            expires_at: r.expires_at,
            revoked_at: r.revoked_at,
            version: r.version,
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
    }
}

fn audit_entry(
    action: &'static str,
    share: &PublicShare,
    view_name: &str,
) -> crate::audit::AuditEntry {
    let entry = crate::audit::entry(action, crate::audit::target::PUBLIC_SHARE)
        .of(Some(share.id))
        .named(format!("{view_name} · 公开链接"));
    match share.kind.as_str() {
        "dashboard" => entry.in_dashboard(share.target_id),
        "record" => entry,
        _ => entry.in_view(share.target_id),
    }
}

/// 新建一条链接（同一条链接的 token 摘要由调用方生成）。
pub async fn create(
    meta: &PgPool,
    n: NewPublicShare,
    view_name: &str,
) -> Result<PublicShare, AppError> {
    create_target(meta, n, view_name, "view", None).await
}
pub async fn create_target(
    meta: &PgPool,
    n: NewPublicShare,
    view_name: &str,
    kind: &str,
    definition: Option<serde_json::Value>,
) -> Result<PublicShare, AppError> {
    let id = mt_core::new_id();
    let mut tx = meta.begin().await.map_err(db_error)?;
    // V4：锁定的视图不能加公开链接（管理员先解锁）
    if kind == "view" {
        crate::views::lock_state_tx(&mut tx, n.target_id)
            .await?
            .ensure_shareable()?;
    } else {
        let sql = if kind == "record" {
            "SELECT r.id FROM mt_data.record r JOIN mt_meta.table_def t ON t.id=r.table_id
                JOIN mt_meta.base b ON b.id=t.base_id WHERE r.id=$1 AND r.deleted_at IS NULL
                AND t.deleted_at IS NULL AND b.deleted_at IS NULL FOR SHARE"
        } else {
            "SELECT d.id FROM mt_meta.dashboard d JOIN mt_meta.base b ON b.id=d.base_id
                WHERE d.id=$1 AND d.deleted_at IS NULL AND b.deleted_at IS NULL FOR SHARE"
        };
        sqlx::query(sql)
            .bind(n.target_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .ok_or_else(|| not_found("分享目标"))?;
    }
    let row: Row = sqlx::query_as(&format!(
        "INSERT INTO mt_meta.public_share ({COLS}) \
         VALUES ($1, $10, $2, $3, $4, $5, $6, $7, $8, $9, NULL, 1, now(), now(),$11) RETURNING {COLS}"
    ))
    .bind(id)
    .bind(n.target_id)
    .bind(n.created_by)
    .bind(json(&n.field_ids)?)
    .bind(n.filter.as_ref().map(json).transpose()?)
    .bind(json(&n.scope)?)
    .bind(&n.token_hash)
    .bind(&n.password_hash)
    .bind(n.expires_at).bind(kind).bind(definition)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let share = PublicShare::try_from(row)?;
    crate::audit::log(
        &mut tx,
        audit_entry(crate::audit::action::SHARE, &share, view_name)
            .after(serde_json::json!({ "op": "create", "version": share.version, "fields": share.field_ids.len() })),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(share)
}

/// 序列化成能直接绑到 jsonb 列的值（绑 Vec<u8> / String 会被当成 bytea / text，列类型对不上）。
fn json<T: serde::Serialize>(v: &T) -> Result<serde_json::Value, AppError> {
    serde_json::to_value(v).map_err(|_| AppError::internal("序列化失败"))
}

/// 按 token 摘要找链接（撤销的也返回：访客端据此区分「不存在」404 与「已撤销」VIEW_SHARE_CLOSED）。
pub async fn by_token_hash(
    meta: &PgPool,
    token_hash: &str,
) -> Result<Option<PublicShare>, AppError> {
    let row: Option<Row> = sqlx::query_as(&format!(
        "SELECT {COLS} FROM mt_meta.public_share WHERE token_hash = $1"
    ))
    .bind(token_hash)
    .fetch_optional(meta)
    .await
    .map_err(db_error)?;
    row.map(PublicShare::try_from).transpose()
}

pub async fn get(meta: &PgPool, id: Uuid) -> Result<PublicShare, AppError> {
    let row: Option<Row> = sqlx::query_as(&format!(
        "SELECT {COLS} FROM mt_meta.public_share WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(meta)
    .await
    .map_err(db_error)?;
    PublicShare::try_from(row.ok_or_else(|| not_found("公开链接不存在"))?)
}

/// 目标视图此刻的名字（进审计用）。视图在回收站里也取得到：撤销 / 轮换一条链接不该因为视图被删了就做不了。
pub async fn view_name(meta: &PgPool, view_id: Uuid) -> Result<String, AppError> {
    let name: Option<String> =
        sqlx::query_scalar("SELECT name FROM mt_meta.view_def WHERE id = $1")
            .bind(view_id)
            .fetch_optional(meta)
            .await
            .map_err(db_error)?;
    Ok(name.unwrap_or_else(|| "（已删除的视图）".to_string()))
}

/// 某个视图上未撤销的链接（包含已过期的管理记录），新的在前。
pub async fn list_active(meta: &PgPool, view_id: Uuid) -> Result<Vec<PublicShare>, AppError> {
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "SELECT {COLS} FROM mt_meta.public_share WHERE target_id = $1 AND revoked_at IS NULL ORDER BY created_at DESC, id"
    ))
    .bind(view_id)
    .fetch_all(meta)
    .await
    .map_err(db_error)?;
    rows.into_iter().map(PublicShare::try_from).collect()
}

/// 轮换：换 token 摘要、版本 +1。行锁保证并发轮换串行，最后那次有效。旧授权是用旧摘要签的，立即失效。
pub async fn rotate(
    meta: &PgPool,
    id: Uuid,
    token_hash: &str,
    view_name: &str,
) -> Result<PublicShare, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    ensure_view_unlocked_tx(&mut tx, id).await?;
    let expiry: Option<(Option<DateTime<Utc>>,)> = sqlx::query_as(
        "SELECT expires_at FROM mt_meta.public_share WHERE id = $1 AND revoked_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let Some((expires_at,)) = expiry else {
        return Err(not_found("公开链接不存在或已撤销"));
    };
    if expires_at.is_some_and(|at| at <= Utc::now()) {
        return Err(invalid("id", "公开链接已过期，不能轮换；请新建一条链接"));
    }
    let row: Option<Row> = sqlx::query_as(&format!(
        "UPDATE mt_meta.public_share SET token_hash = $2, version = version + 1, updated_at = now() \
         WHERE id = $1 AND revoked_at IS NULL RETURNING {COLS}"
    ))
    .bind(id)
    .bind(token_hash)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let share = PublicShare::try_from(row.ok_or_else(|| not_found("公开链接不存在或已撤销"))?)?;
    crate::audit::log(
        &mut tx,
        audit_entry(crate::audit::action::SHARE, &share, view_name)
            .after(serde_json::json!({ "op": "rotate", "version": share.version })),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(share)
}

/// V4：链接指向的视图锁着时不能轮换 / 撤销（管理员先解锁）。已经撤销的链接没有目标动作，不拦；
/// 视图已删（在回收站）时也不拦——S1 要求删掉视图后仍能撤销 / 轮换，不然链接永远挂着。
async fn ensure_view_unlocked_tx(
    tx: &mut Transaction<'_, Postgres>,
    share_id: Uuid,
) -> Result<(), AppError> {
    let target: Option<Uuid> = sqlx::query_scalar(
        "SELECT target_id FROM mt_meta.public_share WHERE id = $1 AND kind='view' AND revoked_at IS NULL",
    )
    .bind(share_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    match target {
        Some(view_id) => match crate::views::lock_state_if_exists_tx(tx, view_id).await? {
            Some(state) => state.ensure_unlocked(),
            None => Ok(()),
        },
        None => Ok(()),
    }
}

/// 撤销（幂等：已经撤销的再撤一次也不报错）。
pub async fn revoke(meta: &PgPool, id: Uuid, view_name: &str) -> Result<PublicShare, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    ensure_view_unlocked_tx(&mut tx, id).await?;
    let row: Option<Row> = sqlx::query_as(&format!(
        "UPDATE mt_meta.public_share SET revoked_at = now(), updated_at = now() \
         WHERE id = $1 AND revoked_at IS NULL RETURNING {COLS}"
    ))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let Some(row) = row else {
        // 已经撤销过：原样返回，不重复记审计
        tx.rollback().await.map_err(db_error)?;
        return get(meta, id).await;
    };
    let share = PublicShare::try_from(row)?;
    {
        crate::audit::log(
            &mut tx,
            audit_entry(crate::audit::action::UNSHARE, &share, view_name)
                .after(serde_json::json!({ "op": "revoke", "version": share.version })),
        )
        .await?;
        tx.commit().await.map_err(db_error)?;
    }
    Ok(share)
}
