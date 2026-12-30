//! SMTP 与群机器人外发队列。认领采用 SKIP LOCKED；发送不在业务事务内。
use chrono::{DateTime, Utc};
use mt_core::{error::AppError, new_id};
use serde::Serialize;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::db_error;

#[derive(Debug, Clone)]
pub struct NewDelivery {
    pub run_id: Uuid,
    pub base_id: Uuid,
    pub step_path: String,
    pub channel: String,
    pub recipient_key: String,
    pub recipient_id: Option<Uuid>,
    pub title: String,
    pub body: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ClaimedDelivery {
    pub id: Uuid,
    pub run_id: Uuid,
    pub base_id: Uuid,
    pub step_path: String,
    pub channel: String,
    pub recipient_id: Option<Uuid>,
    pub title: String,
    pub body: Option<String>,
    pub attempts: i32,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryStatus {
    pub id: Uuid,
    pub step_path: String,
    pub channel: String,
    pub recipient_key: String,
    pub status: String,
    pub attempts: i32,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

pub async fn enqueue(meta: &PgPool, rows: &[NewDelivery]) -> Result<usize, AppError> {
    if rows.is_empty() {
        return Ok(0);
    }
    let mut tx = meta.begin().await.map_err(db_error)?;
    let inserted = enqueue_tx(&mut tx, rows).await?;
    tx.commit().await.map_err(db_error)?;
    Ok(inserted)
}

pub async fn enqueue_with_in_app(
    meta: &PgPool,
    notifications: &[crate::notifications::NewNotification],
    deliveries: &[NewDelivery],
) -> Result<(Vec<Uuid>, usize), AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let ids = crate::notifications::insert_many_tx(&mut tx, notifications).await?;
    let queued = enqueue_tx(&mut tx, deliveries).await?;
    tx.commit().await.map_err(db_error)?;
    if !notifications.is_empty() {
        crate::notifications::notify_users(meta, notifications.iter().map(|n| n.user_id).collect())
            .await;
    }
    Ok((ids, queued))
}

async fn enqueue_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    rows: &[NewDelivery],
) -> Result<usize, AppError> {
    let mut inserted = 0;
    for row in rows {
        let result = sqlx::query(
            "INSERT INTO mt_meta.notification_delivery \
             (id,run_id,base_id,step_path,channel,recipient_key,recipient_id,title,body) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT (run_id,step_path,channel,recipient_key) DO NOTHING"
        ).bind(new_id()).bind(row.run_id).bind(row.base_id).bind(&row.step_path).bind(&row.channel)
            .bind(&row.recipient_key).bind(row.recipient_id).bind(&row.title).bind(&row.body)
            .execute(&mut **tx).await.map_err(db_error)?;
        inserted += result.rows_affected() as usize;
    }
    Ok(inserted)
}

pub async fn claim_due(
    meta: &PgPool,
    limit: i64,
    settings: &mt_core::settings::NotificationSettings,
) -> Result<Vec<ClaimedDelivery>, AppError> {
    // 禁用的渠道保留排队状态，不计入重试次数，也不占用其它渠道的批次。
    let enabled: Vec<_> = [
        ("email", settings.smtp.enabled),
        ("dingtalk", settings.dingtalk.enabled),
        ("wecom", settings.wecom.enabled),
    ]
    .into_iter()
    .filter_map(|(name, on)| on.then_some(name))
    .collect();
    if enabled.is_empty() {
        return Ok(vec![]);
    }
    let mut tx = meta.begin().await.map_err(db_error)?;
    sqlx::query("UPDATE mt_meta.notification_delivery SET status='queued',updated_at=now() WHERE status='sending' AND updated_at < now() - interval '2 minutes'")
        .execute(&mut *tx).await.map_err(db_error)?;
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM mt_meta.notification_delivery WHERE status='queued' AND channel = ANY($2) AND next_attempt_at <= now() \
         ORDER BY next_attempt_at,created_at,id FOR UPDATE SKIP LOCKED LIMIT $1")
        .bind(limit.max(1)).bind(enabled).fetch_all(&mut *tx).await.map_err(db_error)?;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let row = sqlx::query("UPDATE mt_meta.notification_delivery SET status='sending',attempts=attempts+1,updated_at=now() WHERE id=$1 \
            RETURNING id,run_id,base_id,step_path,channel,recipient_id,title,body,attempts")
            .bind(id).fetch_one(&mut *tx).await.map_err(db_error)?;
        out.push(ClaimedDelivery {
            id: row.get("id"),
            run_id: row.get("run_id"),
            base_id: row.get("base_id"),
            step_path: row.get("step_path"),
            channel: row.get("channel"),
            recipient_id: row.get("recipient_id"),
            title: row.get("title"),
            body: row.get("body"),
            attempts: row.get("attempts"),
        });
    }
    tx.commit().await.map_err(db_error)?;
    Ok(out)
}

pub async fn finish(
    meta: &PgPool,
    id: Uuid,
    attempts: i32,
    result: Result<(), &str>,
    retryable: bool,
) -> Result<(), AppError> {
    match result {
        Ok(()) => {
            sqlx::query("UPDATE mt_meta.notification_delivery SET status='sent',title='',body=NULL,error=NULL,finished_at=now(),updated_at=now() WHERE id=$1")
            .bind(id).execute(meta).await.map_err(db_error)?;
        }
        Err(error) if retryable && attempts < 5 => {
            let delay = 1i64 << attempts.min(8);
            sqlx::query("UPDATE mt_meta.notification_delivery SET status='queued',error=$2,next_attempt_at=now()+($3 * interval '1 second'),updated_at=now() WHERE id=$1")
                .bind(id).bind(error.chars().take(240).collect::<String>()).bind(delay).execute(meta).await.map_err(db_error)?;
        }
        Err(error) => {
            // Keep the message body until delivery retention expires so an owner can retry one item.
            sqlx::query("UPDATE mt_meta.notification_delivery SET status='failed',error=$2,finished_at=now(),updated_at=now() WHERE id=$1")
            .bind(id).bind(error.chars().take(240).collect::<String>()).execute(meta).await.map_err(db_error)?;
        }
    }
    Ok(())
}

/// Requeue one failed delivery. The caller checks current executor permissions first.
pub async fn retry_failed(meta: &PgPool, run_id: Uuid, delivery_id: Uuid) -> Result<(), AppError> {
    let affected = sqlx::query(
        "UPDATE mt_meta.notification_delivery \
         SET status='queued',attempts=0,next_attempt_at=now(),error=NULL,finished_at=NULL,updated_at=now() \
         WHERE id=$1 AND run_id=$2 AND status='failed' AND title<>''",
    )
    .bind(delivery_id)
    .bind(run_id)
    .execute(meta)
    .await
    .map_err(db_error)?
    .rows_affected();
    if affected == 1 {
        Ok(())
    } else {
        Err(AppError::new(
            mt_core::error::ErrorCode::WriteConflict,
            "只有仍保留消息内容的失败投递可以重试",
        ))
    }
}

/// Remove terminal delivery rows after their configured retention period.
pub async fn prune(meta: &PgPool, before: DateTime<Utc>) -> Result<u64, AppError> {
    let result = sqlx::query(
        "WITH old AS (SELECT id FROM mt_meta.notification_delivery \
         WHERE status IN ('sent','failed') AND created_at<$1 ORDER BY created_at LIMIT 5000) \
         DELETE FROM mt_meta.notification_delivery d USING old WHERE d.id=old.id",
    )
    .bind(before)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(result.rows_affected())
}

pub async fn list_for_run(meta: &PgPool, run_id: Uuid) -> Result<Vec<DeliveryStatus>, AppError> {
    sqlx::query_as::<_, DeliveryStatus>(
        "SELECT id,step_path,channel,recipient_key,status,attempts,error,created_at,finished_at \
        FROM mt_meta.notification_delivery WHERE run_id=$1 ORDER BY created_at,id",
    )
    .bind(run_id)
    .fetch_all(meta)
    .await
    .map_err(db_error)
}
