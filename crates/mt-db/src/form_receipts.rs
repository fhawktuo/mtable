//! X2 公开表单的访客回执队列（实施方案 05 · X2 步骤 2；合同 docs/API-M2.md §2.6、API-M4 §6）。
//!
//! 与 `notification_delivery` 同一套认领 / 重试 / 清理纪律，差别在：
//! - 一次成功提交最多一封：(record_id, purpose) 唯一，重复入队直接忽略；
//! - 队列里不存邮箱地址：发送时按 (table_id, record_id, field_id) 回读记录里填写者留下的邮箱；
//! - 每张表单每小时最多 [`MAX_RECEIPTS_PER_HOUR`] 封，超了不入队，但提交照常成功。
use chrono::{DateTime, Utc};
use mt_core::{error::AppError, new_id};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::db_error;

/// 目前只有一种用途：提交成功回执。
pub const PURPOSE_SUBMISSION: &str = "submission_receipt";
/// 每张表单每小时最多入队的回执数（限频，防被人当群发器）。
pub const MAX_RECEIPTS_PER_HOUR: i64 = 30;
/// 含首次在内最多尝试次数，与外发队列一致。
pub const MAX_RECEIPT_ATTEMPTS: i32 = 5;

#[derive(Debug, Clone)]
pub struct NewReceipt {
    pub record_id: Uuid,
    pub table_id: Uuid,
    /// 回执邮箱字段（表单配置 `receiptEmailFieldId`）
    pub field_id: Uuid,
    pub view_id: Uuid,
    pub base_id: Uuid,
}

#[derive(Debug, Clone)]
pub struct ClaimedReceipt {
    pub id: Uuid,
    pub record_id: Uuid,
    pub table_id: Uuid,
    pub field_id: Uuid,
    pub view_id: Uuid,
    pub base_id: Uuid,
    pub attempts: i32,
}

/// 入队一封回执。返回是否真的排上了：同一条记录同一用途重复入队、或这张表单一小时内已排满都返回 `Ok(false)`。
pub async fn enqueue(meta: &PgPool, r: &NewReceipt) -> Result<bool, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    // 先锁表单视图这一行：并发的多次提交串行化，限频计数不会被同时越过上限
    sqlx::query("SELECT id FROM mt_meta.view_def WHERE id=$1 FOR UPDATE")
        .bind(r.view_id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    let recent: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.form_receipt WHERE view_id=$1 AND created_at > now() - interval '1 hour'",
    )
    .bind(r.view_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    if recent >= MAX_RECEIPTS_PER_HOUR {
        tx.rollback().await.map_err(db_error)?;
        return Ok(false);
    }
    let inserted = sqlx::query(
        "INSERT INTO mt_meta.form_receipt (id,record_id,table_id,field_id,view_id,base_id,purpose) \
         VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT (record_id,purpose) DO NOTHING",
    )
    .bind(new_id())
    .bind(r.record_id)
    .bind(r.table_id)
    .bind(r.field_id)
    .bind(r.view_id)
    .bind(r.base_id)
    .bind(PURPOSE_SUBMISSION)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?
    .rows_affected();
    tx.commit().await.map_err(db_error)?;
    Ok(inserted > 0)
}

/// 认领到点的回执（卡在 sending 超过 2 分钟的先放回队列）。
pub async fn claim_due(meta: &PgPool, limit: i64) -> Result<Vec<ClaimedReceipt>, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    sqlx::query("UPDATE mt_meta.form_receipt SET status='queued',updated_at=now() WHERE status='sending' AND updated_at < now() - interval '2 minutes'")
        .execute(&mut *tx).await.map_err(db_error)?;
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM mt_meta.form_receipt WHERE status='queued' AND next_attempt_at <= now() \
         ORDER BY next_attempt_at,created_at,id FOR UPDATE SKIP LOCKED LIMIT $1",
    )
    .bind(limit.max(1))
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let row = sqlx::query("UPDATE mt_meta.form_receipt SET status='sending',attempts=attempts+1,updated_at=now() WHERE id=$1 \
            RETURNING id,record_id,table_id,field_id,view_id,base_id,attempts")
            .bind(id).fetch_one(&mut *tx).await.map_err(db_error)?;
        out.push(ClaimedReceipt {
            id: row.get("id"),
            record_id: row.get("record_id"),
            table_id: row.get("table_id"),
            field_id: row.get("field_id"),
            view_id: row.get("view_id"),
            base_id: row.get("base_id"),
            attempts: row.get("attempts"),
        });
    }
    tx.commit().await.map_err(db_error)?;
    Ok(out)
}

/// 记结果：成功 → sent；可重试且没到上限 → 放回队列退避重试；否则 failed。
pub async fn finish(
    meta: &PgPool,
    id: Uuid,
    attempts: i32,
    result: Result<(), &str>,
    retryable: bool,
) -> Result<(), AppError> {
    match result {
        Ok(()) => {
            sqlx::query("UPDATE mt_meta.form_receipt SET status='sent',error=NULL,finished_at=now(),updated_at=now() WHERE id=$1")
                .bind(id).execute(meta).await.map_err(db_error)?;
        }
        Err(error) if retryable && attempts < MAX_RECEIPT_ATTEMPTS => {
            let delay = 1i64 << attempts.min(8);
            sqlx::query("UPDATE mt_meta.form_receipt SET status='queued',error=$2,next_attempt_at=now()+($3 * interval '1 second'),updated_at=now() WHERE id=$1")
                .bind(id).bind(error.chars().take(240).collect::<String>()).bind(delay).execute(meta).await.map_err(db_error)?;
        }
        Err(error) => {
            sqlx::query("UPDATE mt_meta.form_receipt SET status='failed',error=$2,finished_at=now(),updated_at=now() WHERE id=$1")
                .bind(id).bind(error.chars().take(240).collect::<String>()).execute(meta).await.map_err(db_error)?;
        }
    }
    Ok(())
}

/// 清掉过保留期的终态行（与外发队列同一保留期）。
pub async fn prune(meta: &PgPool, before: DateTime<Utc>) -> Result<u64, AppError> {
    let result = sqlx::query(
        "WITH old AS (SELECT id FROM mt_meta.form_receipt \
         WHERE status IN ('sent','failed') AND created_at<$1 ORDER BY created_at LIMIT 5000) \
         DELETE FROM mt_meta.form_receipt d USING old WHERE d.id=old.id",
    )
    .bind(before)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(result.rows_affected())
}
