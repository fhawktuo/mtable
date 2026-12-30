//! 站内通知（合同 docs/API-M3.md §6）：自动化的 send_notification 步骤写入，每个收件人一行。
//! 这里管写入、收件箱的读取（只看自己的）、标记已读、未读数和过期清理。全部用运行时查询（原因见 dashboards.rs）。

use chrono::{DateTime, Utc};
use mt_core::error::AppError;
use mt_core::history::Cursor;
use mt_core::history::{ActorKind, ActorRef};
use mt_core::new_id;
use mt_core::notification::{Notification, NotificationKind};
use sqlx::postgres::PgPool;
use uuid::Uuid;

use crate::error::{db_error, not_found};

/// 过期通知默认保留多少天（MT_NOTIFICATION_RETENTION_DAYS）
pub const DEFAULT_RETENTION_DAYS: i64 = 90;
/// 过期通知一次最多删这么多行
const PRUNE_BATCH: i64 = 5000;

/// 读一条通知的列：Base 名、自动化名、引起人的名字是关联出来的，已删的为 NULL。表与别名见 [FROM]。
const COLS: &str = "n.id, n.user_id, n.base_id, b.name AS base_name, n.automation_id, a.name AS automation_name, \
     n.run_id, n.title, n.body, \
     n.table_id, n.record_id, n.kind, n.actor_id, u.name AS actor_name, n.comment_id, n.read_at, n.created_at";
const FROM: &str = "mt_meta.notification n \
     LEFT JOIN mt_meta.base b ON b.id = n.base_id AND b.deleted_at IS NULL \
     LEFT JOIN mt_meta.automation a ON a.id = n.automation_id AND a.deleted_at IS NULL \
     LEFT JOIN mt_meta.app_user u ON u.id = n.actor_id";

pub struct NewNotification {
    pub user_id: Uuid,
    pub base_id: Uuid,
    pub automation_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub title: String,
    pub body: Option<String>,
    /// 点进去看的那条记录
    pub table_id: Option<Uuid>,
    pub record_id: Option<Uuid>,
    pub kind: NotificationKind,
    /// 是谁引起的；自动化 / 匿名表单 → None
    pub actor_id: Option<Uuid>,
    /// mention 才有
    pub comment_id: Option<Uuid>,
}

impl NewNotification {
    /// 自动化 send_notification 写的那种（M3）。
    #[allow(
        clippy::too_many_arguments,
        reason = "和列一一对应，调用处只有 worker 一处"
    )]
    pub fn automation(
        user_id: Uuid,
        base_id: Uuid,
        automation_id: Uuid,
        run_id: Uuid,
        title: String,
        body: Option<String>,
        table_id: Option<Uuid>,
        record_id: Option<Uuid>,
    ) -> Self {
        Self {
            user_id,
            base_id,
            automation_id: Some(automation_id),
            run_id: Some(run_id),
            title,
            body,
            table_id,
            record_id,
            kind: NotificationKind::Automation,
            actor_id: None,
            comment_id: None,
        }
    }
}

/// 一次写入一批（一条运行给几个收件人各发一行）。返回每条通知的 id，顺序与 rows 一致。
/// 写完给每个收件人发实时信号（铃铛立刻 +1，合同 API-M4 §4.1）；worker 写的也走这里。
pub async fn insert_many(meta: &PgPool, rows: &[NewNotification]) -> Result<Vec<Uuid>, AppError> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut tx = meta.begin().await.map_err(db_error)?;
    let ids = insert_many_tx(&mut tx, rows).await?;
    tx.commit().await.map_err(db_error)?;
    notify_users(meta, rows.iter().map(|n| n.user_id).collect()).await;
    Ok(ids)
}

/// 在调用方的事务里写一批通知（不发信号，由调用方提交后调 [notify_users]）。
pub(crate) async fn insert_many_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    rows: &[NewNotification],
) -> Result<Vec<Uuid>, AppError> {
    let ids: Vec<Uuid> = rows.iter().map(|_| new_id()).collect();
    for (i, n) in rows.iter().enumerate() {
        sqlx::query(
            "INSERT INTO mt_meta.notification \
             (id, user_id, base_id, automation_id, run_id, title, body, table_id, record_id, \
              kind, actor_id, comment_id, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, now())",
        )
        .bind(ids[i])
        .bind(n.user_id)
        .bind(n.base_id)
        .bind(n.automation_id)
        .bind(n.run_id)
        .bind(&n.title)
        .bind(&n.body)
        .bind(n.table_id)
        .bind(n.record_id)
        .bind(n.kind.as_str())
        .bind(n.actor_id)
        .bind(n.comment_id)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    }
    Ok(ids)
}

/// 给这些人发「收件箱变了」的实时信号（去重）。
pub async fn notify_users(meta: &PgPool, users: Vec<Uuid>) {
    let mut users = users;
    users.sort();
    users.dedup();
    for user_id in users {
        crate::live::notify(meta, &mt_core::live::Signal::Notifications { user_id }).await;
    }
}

/// 收件箱列表的查询条件（合同 §6.2）。
pub struct NotificationQuery {
    pub limit: i64,
    pub cursor: Option<Cursor>,
    /// 只要未读的
    pub unread_only: bool,
}

/// 收件箱的一页。unread_count 是这个人的全部未读数，不受筛选和分页影响。
pub struct NotificationPage {
    pub items: Vec<Notification>,
    pub next_cursor: Option<String>,
    pub unread_count: i64,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    user_id: Uuid,
    base_id: Uuid,
    base_name: Option<String>,
    automation_id: Option<Uuid>,
    automation_name: Option<String>,
    run_id: Option<Uuid>,
    title: String,
    body: Option<String>,
    table_id: Option<Uuid>,
    record_id: Option<Uuid>,
    kind: String,
    actor_id: Option<Uuid>,
    actor_name: Option<String>,
    comment_id: Option<Uuid>,
    read_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

impl From<Row> for Notification {
    fn from(r: Row) -> Self {
        Self {
            id: r.id,
            user_id: r.user_id,
            base_id: r.base_id,
            base_name: r.base_name,
            automation_id: r.automation_id,
            automation_name: r.automation_name,
            run_id: r.run_id,
            title: r.title,
            body: r.body,
            table_id: r.table_id,
            record_id: r.record_id,
            kind: NotificationKind::parse(&r.kind).unwrap_or(NotificationKind::Automation),
            actor: r.actor_id.map(|id| ActorRef {
                id: Some(id),
                kind: ActorKind::User,
                name: r.actor_name.clone(),
            }),
            comment_id: r.comment_id,
            read_at: r.read_at,
            created_at: r.created_at,
        }
    }
}

/// 我的收件箱：新的在前，按 (created_at, id) 键集翻页。
pub async fn list(
    meta: &PgPool,
    user_id: Uuid,
    q: &NotificationQuery,
) -> Result<NotificationPage, AppError> {
    // 多取一条判断还有没有下一页
    let unread = if q.unread_only {
        " AND n.read_at IS NULL"
    } else {
        ""
    };
    let (older, lim) = match q.cursor {
        // 游标占 $2 / $3，limit 顺延到 $4
        Some(_) => (" AND (n.created_at, n.id) < ($2, $3)", 4),
        None => ("", 2),
    };
    let sql = format!(
        "SELECT {COLS} FROM {FROM} WHERE n.user_id = $1{unread}{older} \
         ORDER BY n.created_at DESC, n.id DESC LIMIT ${lim}"
    );
    let mut cmd = sqlx::query_as::<_, Row>(&sql).bind(user_id);
    if let Some(c) = &q.cursor {
        cmd = cmd.bind(c.at).bind(c.id);
    }
    let mut rows: Vec<Row> = cmd
        .bind(q.limit + 1)
        .fetch_all(meta)
        .await
        .map_err(db_error)?;
    let next_cursor = if rows.len() as i64 > q.limit {
        rows.pop();
        rows.last().map(|r| {
            Cursor {
                at: r.created_at,
                id: r.id,
            }
            .encode()
        })
    } else {
        None
    };
    let unread_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.notification WHERE user_id = $1 AND read_at IS NULL",
    )
    .bind(user_id)
    .fetch_one(meta)
    .await
    .map_err(db_error)?;
    Ok(NotificationPage {
        items: rows.into_iter().map(Into::into).collect(),
        next_cursor,
        unread_count,
    })
}

/// 我的未读数。
pub async fn unread_count(meta: &PgPool, user_id: Uuid) -> Result<i64, AppError> {
    sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.notification WHERE user_id = $1 AND read_at IS NULL",
    )
    .bind(user_id)
    .fetch_one(meta)
    .await
    .map_err(db_error)
}

/// 我的一条通知；不是我的（或已删）→ 404。
pub async fn get(meta: &PgPool, user_id: Uuid, id: Uuid) -> Result<Notification, AppError> {
    let sql = format!("SELECT {COLS} FROM {FROM} WHERE n.id = $1 AND n.user_id = $2");
    sqlx::query_as::<_, Row>(&sql)
        .bind(id)
        .bind(user_id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?
        .map(Into::into)
        .ok_or_else(|| not_found("通知"))
}

/// 标记已读。已读过也成功，而且不改原来的已读时间；返回这条通知。不是我的（或已删）→ 404。
pub async fn mark_read(meta: &PgPool, user_id: Uuid, id: Uuid) -> Result<Notification, AppError> {
    sqlx::query(
        "UPDATE mt_meta.notification SET read_at = now() \
         WHERE id = $1 AND user_id = $2 AND read_at IS NULL",
    )
    .bind(id)
    .bind(user_id)
    .execute(meta)
    .await
    .map_err(db_error)?;
    get(meta, user_id, id).await
}

/// 全部标为已读。返回这次改了几条。
pub async fn mark_all_read(meta: &PgPool, user_id: Uuid) -> Result<u64, AppError> {
    let done = sqlx::query(
        "UPDATE mt_meta.notification SET read_at = now() WHERE user_id = $1 AND read_at IS NULL",
    )
    .bind(user_id)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(done.rows_affected())
}

/// 从我的收件箱删掉一条（直接删行）。返回删没删到。
pub async fn delete(meta: &PgPool, user_id: Uuid, id: Uuid) -> Result<bool, AppError> {
    let done = sqlx::query("DELETE FROM mt_meta.notification WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(user_id)
        .execute(meta)
        .await
        .map_err(db_error)?;
    Ok(done.rows_affected() > 0)
}

/// 删掉 created_at 早于 before 的通知（一次最多一批）。返回删了几条。
pub async fn prune(meta: &PgPool, before: DateTime<Utc>) -> Result<u64, AppError> {
    let done = sqlx::query(
        "DELETE FROM mt_meta.notification WHERE id IN ( \
         SELECT id FROM mt_meta.notification WHERE created_at < $1 ORDER BY created_at LIMIT $2)",
    )
    .bind(before)
    .bind(PRUNE_BATCH)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(done.rows_affected())
}

pub async fn push_subscription(
    pool: &PgPool,
    user: Uuid,
    endpoint: &str,
    enable: bool,
) -> Result<(), AppError> {
    if !enable {
        sqlx::query("DELETE FROM mt_meta.push_device WHERE user_id=$1 AND endpoint=$2")
            .bind(user)
            .bind(endpoint)
            .execute(pool)
            .await
            .map_err(db_error)?;
        return Ok(());
    }
    let mut tx = pool.begin().await.map_err(db_error)?;
    sqlx::query("SELECT user_id FROM mt_meta.workspace_member WHERE user_id=$1 AND workspace_id=$2 FOR UPDATE").bind(user).bind(crate::DEFAULT_WORKSPACE_ID).fetch_optional(&mut *tx).await.map_err(db_error)?.ok_or_else(||not_found("成员"))?;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.push_device WHERE user_id=$1 AND endpoint<>$2",
    )
    .bind(user)
    .bind(endpoint)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    if count >= 10 {
        return Err(mt_core::field::invalid("endpoint", "最多订阅 10 台设备"));
    }
    let saved=sqlx::query("INSERT INTO mt_meta.push_device (user_id,endpoint,workspace_id) VALUES ($1,$2,$3) ON CONFLICT(endpoint) DO UPDATE SET attempts=0 WHERE push_device.user_id=$1").bind(user).bind(endpoint).bind(crate::DEFAULT_WORKSPACE_ID).execute(&mut *tx).await.map_err(db_error)?;
    if saved.rows_affected() == 0 {
        return Err(mt_core::field::invalid("endpoint", "设备已绑定，需先退订"));
    }
    tx.commit().await.map_err(db_error)
}

pub async fn claim_push(pool: &PgPool) -> Result<Option<(String, i64)>, AppError> {
    sqlx::query_as("UPDATE mt_meta.push_device p SET attempts=attempts+1,pending_at=now()+interval '45 seconds'
      WHERE p.endpoint=(SELECT d.endpoint FROM mt_meta.push_device d JOIN mt_meta.app_user u ON u.id=d.user_id AND u.status='active' AND u.deleted_at IS NULL
      WHERE d.pending_at<=now() ORDER BY d.pending_at LIMIT 1 FOR UPDATE OF d SKIP LOCKED)
      RETURNING endpoint,generation").fetch_optional(pool).await.map_err(db_error)
}

pub async fn finish_push(
    pool: &PgPool,
    endpoint: &str,
    generation: i64,
    status: Option<u16>,
) -> Result<(), AppError> {
    if matches!(status, Some(404 | 410)) {
        sqlx::query("DELETE FROM mt_meta.push_device WHERE endpoint=$1 AND generation=$2")
            .bind(endpoint)
            .bind(generation)
            .execute(pool)
            .await
            .map_err(db_error)?;
    } else {
        sqlx::query("UPDATE mt_meta.push_device SET pending_at=CASE WHEN $3 OR attempts>=5 THEN NULL ELSE now()+interval '1 minute' * power(2,attempts) END WHERE endpoint=$1 AND generation=$2")
        .bind(endpoint).bind(generation).bind(status.is_some_and(|code|(200..300).contains(&code))).execute(pool).await.map_err(db_error)?;
    }
    Ok(())
}
