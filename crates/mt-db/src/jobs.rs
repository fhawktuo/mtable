//! 导入 / 导出任务行（合同 docs/API-M5.md §1、§2；表 mt_meta.job，迁移 0011）。
//!
//! 一行一个任务，也是它的日志：结果文件到期删了、行还留着（MT_JOB_RETENTION_DAYS）。
//! 这里只管行的读写和状态流转；怎么导出见 exports.rs，怎么导入见 imports.rs。
//! 状态一变就发实时信号 jobs.changed——前端的进度条靠它，不轮询。

use std::{future::Future, time::Duration};

use chrono::{DateTime, Utc};
use mt_core::error::AppError;
// 任务类型跟着任务行走：接口和 worker 从这里拿，不用再翻 mt-core::export
pub use mt_core::export::{Job, JobKind, JobProgress, JobStatus};
use mt_core::history::{ActorKind, ActorRef};
use serde_json::Value;
use sqlx::postgres::PgPool;
use uuid::Uuid;

use crate::error::{db_error, not_found};

/// 任务行保留多久（MT_JOB_RETENTION_DAYS）：文件早删了，行是「谁什么时候导过什么」的日志。
pub const DEFAULT_RETENTION_DAYS: i64 = 365;
/// 过期任务行一次最多删这么多
const PRUNE_BATCH: i64 = 5000;

const COLS: &str = "j.id, j.kind, j.base_id, j.table_id, j.view_id, j.status, j.file_name, j.size, \
     j.storage_key, j.request, j.result, j.progress, j.error, j.requested_by, u.name AS requester_name, \
     j.created_at, j.started_at, j.finished_at, j.expires_at, j.file_deleted_at";
const FROM: &str = "mt_meta.job j LEFT JOIN mt_meta.app_user u ON u.id = j.requested_by";

/// 建一个任务要给的。
pub struct NewJob {
    pub id: Uuid,
    pub kind: JobKind,
    /// 导入 / 导出一定有；系统任务（[JobKind::is_system]）为 None。
    pub base_id: Option<Uuid>,
    pub table_id: Option<Uuid>,
    pub view_id: Option<Uuid>,
    pub status: JobStatus,
    pub file_name: String,
    /// 已经有的文件（导入的源文件）；结果文件跑完才写的 → None 也行，键由调用方定
    pub storage_key: Option<String>,
    pub size: Option<i64>,
    /// 建任务那一刻定下来的参数（导出的 ExportSpec、导入的映射）
    pub request: Value,
    /// 结果文件保留到什么时候
    pub expires_at: Option<DateTime<Utc>>,
    pub requested_by: Uuid,
}

/// 任务行的全部列（内部用）；对外给 [Job]。
#[derive(sqlx::FromRow)]
pub struct Row {
    pub id: Uuid,
    pub kind: String,
    pub base_id: Option<Uuid>,
    pub table_id: Option<Uuid>,
    pub view_id: Option<Uuid>,
    pub status: String,
    pub file_name: String,
    pub size: Option<i64>,
    pub storage_key: Option<String>,
    pub request: Value,
    pub result: Option<Value>,
    pub progress: Option<Value>,
    pub error: Option<String>,
    pub requested_by: Uuid,
    pub requester_name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
    pub file_deleted_at: Option<DateTime<Utc>>,
}

impl Row {
    /// 导入 / 导出的任务行一定挂在某个 Base 下；系统任务（存储迁移 / 清理）没有。
    pub fn base(&self) -> Result<Uuid, AppError> {
        self.base_id.ok_or_else(|| not_found("任务"))
    }
}

impl From<Row> for Job {
    fn from(r: Row) -> Self {
        let job_type = JobKind::parse(&r.kind).unwrap_or(JobKind::Export);
        // 平铺到最外层的只放这一类任务对外的几个键：导出 = format / fields（.ics 加 range / skipped）；导入 = sheets / result
        let detail = match job_type {
            JobKind::Export => {
                let mut d = serde_json::Map::new();
                d.insert("format".into(), r.request["format"].clone());
                d.insert("fields".into(), r.request["fields"].clone());
                if let Some(ics) = r.request.get("ics") {
                    d.insert(
                        "range".into(),
                        serde_json::json!({ "from": ics["from"], "to": ics["to"] }),
                    );
                }
                if let Some(skipped) = r.result.as_ref().and_then(|res| res.get("skipped")) {
                    d.insert("skipped".into(), skipped.clone());
                }
                Value::Object(d)
            }
            JobKind::Import => {
                // encoding / delimiter 来自上传时的 source；sheets / timeZone / onError / newChoices 是提交那一刻定下的
                let mut d = serde_json::Map::new();
                let req = r.request.as_object();
                if let Some(src) = req.and_then(|o| o.get("source")).and_then(Value::as_object) {
                    for k in ["encoding", "delimiter"] {
                        if let Some(v) = src.get(k) {
                            d.insert(k.to_string(), v.clone());
                        }
                    }
                }
                if let Some(obj) = req {
                    for k in [
                        "sheets",
                        "syncRows",
                        "timeZone",
                        "onError",
                        "newChoices",
                        "newLinkedRecords",
                    ] {
                        if let Some(v) = obj.get(k) {
                            d.insert(k.to_string(), v.clone());
                        }
                    }
                }
                if let Some(res) = &r.result {
                    d.insert("result".to_string(), res.clone());
                }
                Value::Object(d)
            }
            // 存储迁移 / 清理：结果就是对外的东西（migrated / skipped / failed / bytes）
            JobKind::StorageMigrate | JobKind::StorageCleanup => {
                r.result.clone().unwrap_or(Value::Null)
            }
        };
        Self {
            id: r.id,
            job_type,
            base_id: r.base_id,
            table_id: r.table_id,
            view_id: r.view_id,
            file_name: r.file_name,
            requested_by: ActorRef {
                id: Some(r.requested_by),
                kind: ActorKind::User,
                name: r.requester_name,
            },
            status: JobStatus::parse(&r.status).unwrap_or(JobStatus::Failed),
            rows: r
                .result
                .as_ref()
                .and_then(|v| v.get("rows"))
                .and_then(Value::as_i64),
            progress: r
                .progress
                .as_ref()
                .and_then(|p| serde_json::from_value(p.clone()).ok()),
            size: r.size,
            error: r.error,
            created_at: r.created_at,
            started_at: r.started_at,
            finished_at: r.finished_at,
            expires_at: r.expires_at,
            file_deleted_at: r.file_deleted_at,
            detail,
        }
    }
}

/// 状态一变就广播 jobs.changed（合同 §2.1）。
pub async fn notify(meta: &PgPool, job: &Job) {
    broadcast(
        meta,
        job.base_id,
        job.id,
        job.job_type,
        job.status,
        job.progress,
    )
    .await;
}

pub(crate) async fn broadcast(
    meta: &PgPool,
    base_id: Option<Uuid>,
    job_id: Uuid,
    job_type: JobKind,
    status: JobStatus,
    progress: Option<JobProgress>,
) {
    crate::live::notify(
        meta,
        &mt_core::live::Signal::Jobs {
            base_id,
            job_id,
            job_type: job_type.as_str().to_string(),
            status: status.as_str().to_string(),
            progress,
        },
    )
    .await;
}

/// 读一条任务行；没有（或不是这个 Base 的）→ 404。
pub async fn get(meta: &PgPool, id: Uuid) -> Result<Row, AppError> {
    get_q(meta, id).await?.ok_or_else(|| not_found("任务"))
}

async fn get_q(meta: &PgPool, id: Uuid) -> Result<Option<Row>, AppError> {
    let sql = format!("SELECT {COLS} FROM {FROM} WHERE j.id = $1");
    sqlx::query_as::<_, Row>(&sql)
        .bind(id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)
}

/// 对外的任务形状。
pub async fn get_job(meta: &PgPool, id: Uuid) -> Result<Job, AppError> {
    Ok(get(meta, id).await?.into())
}

/// 某一类的任务；类型不对 → 404（别把导入任务的 id 拿来当导出用）。
pub async fn get_of_kind(meta: &PgPool, id: Uuid, kind: JobKind) -> Result<Job, AppError> {
    let row = get(meta, id).await?;
    if JobKind::parse(&row.kind) != Some(kind) {
        return Err(not_found(kind_label(kind)));
    }
    Ok(row.into())
}

fn kind_label(kind: JobKind) -> &'static str {
    match kind {
        JobKind::Import => "导入任务",
        JobKind::Export => "导出任务",
        JobKind::StorageMigrate => "存储迁移任务",
        JobKind::StorageCleanup => "存储清理任务",
    }
}

/// 某个 Base 的任务，新的在前。
pub async fn list_by_base(meta: &PgPool, base_id: Uuid, limit: i64) -> Result<Vec<Job>, AppError> {
    let sql = format!(
        "SELECT {COLS} FROM {FROM} WHERE j.base_id = $1 ORDER BY j.created_at DESC, j.id DESC LIMIT $2"
    );
    let rows: Vec<Row> = sqlx::query_as::<_, Row>(&sql)
        .bind(base_id)
        .bind(limit)
        .fetch_all(meta)
        .await
        .map_err(db_error)?;
    Ok(rows.into_iter().map(Into::into).collect())
}

/// 系统任务（不挂 Base）：存储页签上看，新的在前。
pub async fn list_system(meta: &PgPool, limit: i64) -> Result<Vec<Job>, AppError> {
    let sql = format!(
        "SELECT {COLS} FROM {FROM} WHERE j.base_id IS NULL ORDER BY j.created_at DESC, j.id DESC LIMIT $1"
    );
    let rows: Vec<Row> = sqlx::query_as::<_, Row>(&sql)
        .bind(limit)
        .fetch_all(meta)
        .await
        .map_err(db_error)?;
    Ok(rows.into_iter().map(Into::into).collect())
}

/// 同一时刻只跑一个系统任务：有排队 / 进行中的就返回它。
pub async fn system_in_progress(meta: &PgPool) -> Result<Option<Job>, AppError> {
    let sql = format!(
        "SELECT {COLS} FROM {FROM} WHERE j.base_id IS NULL AND j.status IN ('queued', 'running') \
         ORDER BY j.created_at LIMIT 1"
    );
    let row: Option<Row> = sqlx::query_as::<_, Row>(&sql)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?;
    Ok(row.map(Into::into))
}

/// 被取消的任务：状态已经是 cancelled，把做到一半的结果补上（执行方收尾时调），并广播。
pub async fn finish_cancelled(meta: &PgPool, id: Uuid, result: Value) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE mt_meta.job SET result = $2::jsonb, finished_at = now() \
         WHERE id = $1 AND status = 'cancelled'",
    )
    .bind(id)
    .bind(result)
    .execute(meta)
    .await
    .map_err(db_error)?;
    if let Ok(job) = get_job(meta, id).await {
        notify(meta, &job).await;
    }
    Ok(())
}

/// 修改存储设置与提交系统任务共用同一事务锁，包含首次还没有设置行的情况。
pub(crate) async fn lock_storage_idle(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
) -> Result<(), AppError> {
    lock_scope_tx(tx, "storage", Uuid::nil()).await?;
    let busy: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM mt_meta.job WHERE base_id IS NULL AND status IN ('queued','running') LIMIT 1",
    ).fetch_optional(&mut **tx).await.map_err(db_error)?;
    if let Some(id) = busy {
        return Err(AppError::new(
            mt_core::ErrorCode::JobInProgress,
            "有存储任务还在进行，请等它结束再操作",
        )
        .with_details(serde_json::json!({"jobId": id})));
    }
    Ok(())
}

/// 与设置修改串行化，锁内再检查确认时看到的版本。
pub async fn insert(meta: &PgPool, j: &NewJob) -> Result<Job, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    lock_storage_idle(&mut tx).await?;
    if let Some(version) = j.request["settingsVersion"].as_i64() {
        let current: Option<i64> =
            sqlx::query_scalar("SELECT version FROM mt_meta.app_setting WHERE id = 1")
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?;
        if current.unwrap_or(0) != version {
            return Err(AppError::new(
                mt_core::ErrorCode::VersionConflict,
                "存储设置已变化，请刷新后重新确认",
            ));
        }
    }
    if j.kind == JobKind::StorageCleanup {
        // 最近一次从该位置迁出的任务没有成功时，不能清理唯一的源副本。
        let incomplete: Option<bool> = sqlx::query_scalar(
            "SELECT status <> 'done' OR (result->>'failed') IS DISTINCT FROM '0'
             FROM mt_meta.job WHERE kind = 'storage_migrate' AND request->>'from' = $1
             AND (status <> 'cancelled' OR started_at IS NOT NULL)
             AND (request->'target' IS NULL OR CASE WHEN $1 = 'local'
                THEN request->'target'->>'localDir' = $2::jsonb->>'localDir'
                ELSE (request->'target') - ARRAY['backend','localDir'] = ($2::jsonb - ARRAY['backend','localDir']) END)
             ORDER BY created_at DESC, id DESC LIMIT 1",
        ).bind(j.request["backend"].as_str()).bind(j.request.get("target"))
         .fetch_optional(&mut *tx).await.map_err(db_error)?;
        if incomplete == Some(true) {
            return Err(AppError::new(
                mt_core::ErrorCode::ValidationFailed,
                "最近一次迁移未成功，请重新迁移并核对文件后再清理",
            ));
        }
    }
    insert_tx(&mut tx, j).await?;
    tx.commit().await.map_err(db_error)?;
    let job = get_job(meta, j.id).await?;
    notify(meta, &job).await;
    Ok(job)
}

/// 在调用方的事务里写一条任务行。
pub(crate) async fn insert_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    j: &NewJob,
) -> Result<(), AppError> {
    let running = j.status == JobStatus::Running;
    sqlx::query(
        "INSERT INTO mt_meta.job \
         (id, kind, base_id, table_id, view_id, status, file_name, size, storage_key, request, \
          expires_at, requested_by, created_at, started_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, now(), CASE WHEN $13 THEN clock_timestamp() ELSE NULL END)",
    )
    .bind(j.id)
    .bind(j.kind.as_str())
    .bind(j.base_id)
    .bind(j.table_id)
    .bind(j.view_id)
    .bind(j.status.as_str())
    .bind(&j.file_name)
    .bind(j.size)
    .bind(j.storage_key.as_deref())
    .bind(&j.request)
    .bind(j.expires_at)
    .bind(j.requested_by)
    .bind(running)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// 同一目标上正在进行（analyzed / queued / running）的任务数：导出按视图，导入按 Base。
///
/// 只有尚未提交的分析结果会因源文件过期而释放名额。排队中或已执行的任务
/// 即使跨过文件保留期，仍必须占用名额，直至执行结束或被回收。
pub(crate) async fn count_in_progress_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    kind: JobKind,
    base_id: Uuid,
    view_id: Option<Uuid>,
) -> Result<i64, AppError> {
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mt_meta.job \
         WHERE kind = $1 AND base_id = $2 AND ($3::uuid IS NULL OR view_id = $3) \
           AND (status IN ('queued', 'running') OR (status = 'analyzed' \
                AND file_deleted_at IS NULL AND (expires_at IS NULL OR expires_at > now())))",
    )
    .bind(kind.as_str())
    .bind(base_id)
    .bind(view_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(n)
}

/// 正在进行的任务里最早的那个（报 409 时把它的 id 带给前端，方便直接跳过去）。
pub(crate) async fn first_in_progress_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    kind: JobKind,
    base_id: Uuid,
    view_id: Option<Uuid>,
) -> Result<Option<InProgress>, AppError> {
    let row: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT id, status FROM mt_meta.job \
         WHERE kind = $1 AND base_id = $2 AND ($3::uuid IS NULL OR view_id = $3) \
           AND (status IN ('queued', 'running') OR (status = 'analyzed' \
                AND file_deleted_at IS NULL AND (expires_at IS NULL OR expires_at > now()))) \
         ORDER BY created_at LIMIT 1",
    )
    .bind(kind.as_str())
    .bind(base_id)
    .bind(view_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(row.and_then(|(id, s)| JobStatus::parse(&s).map(|status| InProgress { id, status })))
}

/// 卡在半路的任务：id 与状态。
#[derive(Debug, Clone, Copy)]
pub(crate) struct InProgress {
    pub id: Uuid,
    pub status: JobStatus,
}

/// 建任务前先锁住「同一个目标」，数进行中的再插入才不会两个请求同时挤进去。
pub(crate) async fn lock_scope_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &str,
    id: Uuid,
) -> Result<(), AppError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("{scope}:{id}"))
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

/// 排队的 → 进行中。已经是进行中（同步导出建出来就是）返回 false；别的情况也返回 false。
pub async fn mark_running(meta: &PgPool, id: Uuid) -> Result<bool, AppError> {
    let done = sqlx::query(
        "UPDATE mt_meta.job SET status = 'running', started_at = clock_timestamp() \
         WHERE id = $1 AND status = 'queued' RETURNING id",
    )
    .bind(id)
    .fetch_optional(meta)
    .await
    .map_err(db_error)?;
    if done.is_some()
        && let Ok(job) = get_job(meta, id).await
    {
        notify(meta, &job).await;
    }
    Ok(done.is_some())
}

/// 记进度（已处理 / 总数），并广播出去。
pub async fn set_progress(
    meta: &PgPool,
    id: Uuid,
    base_id: Option<Uuid>,
    kind: JobKind,
    progress: JobProgress,
) -> Result<(), AppError> {
    let updated = sqlx::query(
        "UPDATE mt_meta.job SET progress = $2::jsonb WHERE id = $1 AND status = 'running'",
    )
    .bind(id)
    .bind(serde_json::to_value(progress).unwrap_or(Value::Null))
    .execute(meta)
    .await
    .map_err(db_error)?;
    if updated.rows_affected() > 0 {
        broadcast(meta, base_id, id, kind, JobStatus::Running, Some(progress)).await;
    }
    Ok(())
}

/// 任务怎么结束的。
pub enum Outcome {
    Done {
        result: Value,
        size: i64,
    },
    Failed {
        error: String,
    },
    /// 写到一半被叫停（导入被取消）：已经写进去的留着，结果里记着停在哪。
    /// 文件清理成功后由执行方单独标记。
    Discarded {
        processed: i64,
        result: Value,
        error: String,
    },
}

/// 结束一个任务（done / failed / discarded），finished_at = now()，并广播。
pub async fn finish(meta: &PgPool, id: Uuid, outcome: &Outcome) -> Result<(), AppError> {
    try_finish(meta, id, outcome).await.map(|_| ())
}

/// 与取消竞争时，仅实际改变状态的一方发送终态通知。
pub(crate) async fn try_finish(
    meta: &PgPool,
    id: Uuid,
    outcome: &Outcome,
) -> Result<bool, AppError> {
    let updated = match outcome {
        Outcome::Done { result, size } => sqlx::query(
            "UPDATE mt_meta.job SET status = 'done', result = $2::jsonb, size = $3, \
                 finished_at = now() WHERE id = $1 AND status = 'running'",
        )
        .bind(id)
        .bind(result)
        .bind(size)
        .execute(meta)
        .await
        .map_err(db_error)?,
        Outcome::Discarded {
            processed,
            result,
            error,
        } => {
            // 取消可能与一批数据的 COMMIT 重叠。终态通知和详情必须看到同一份实际进度。
            sqlx::query(
                "UPDATE mt_meta.job SET status = 'discarded', result = $2::jsonb, error = $3, \
                 progress = jsonb_build_object('processed', $4::bigint, 'total', request->'plan'->'totalRows'), \
                 finished_at = now() \
                 WHERE id = $1 AND status IN ('running', 'cancelled')",
            )
            .bind(id)
            .bind(result)
            .bind(error)
            .bind(processed)
            .execute(meta)
            .await
            .map_err(db_error)?
        }
        Outcome::Failed { error } => {
            sqlx::query(
                // 导入以源文件实际删除成功为准，失败则保留给定期清理重试。
                "UPDATE mt_meta.job SET status = 'failed', error = $2, finished_at = now(), \
                 file_deleted_at = CASE WHEN kind = 'import' THEN file_deleted_at ELSE now() END WHERE id = $1 AND status IN ('queued', 'running')",
            )
            .bind(id)
            .bind(error)
            .execute(meta)
            .await
            .map_err(db_error)?
        }
    };
    if updated.rows_affected() == 0 {
        return Ok(false);
    }
    if let Ok(job) = get_job(meta, id).await {
        notify(meta, &job).await;
    }
    Ok(true)
}

/// 现在的状态；行没了 → None。
pub async fn status(meta: &PgPool, id: Uuid) -> Result<Option<JobStatus>, AppError> {
    let raw: Option<String> = sqlx::query_scalar("SELECT status FROM mt_meta.job WHERE id = $1")
        .bind(id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?;
    Ok(raw.and_then(|s| JobStatus::parse(&s)))
}

/// 取消一个排队 / 进行中的任务。返回取消后的任务；已经结束的 → None。
/// 导入任务的源文件由删除方在实际成功后标记，失败则由定期清理重试。
pub async fn cancel(meta: &PgPool, id: Uuid) -> Result<Option<Job>, AppError> {
    let hit = sqlx::query(
        "UPDATE mt_meta.job SET status = 'cancelled', finished_at = now(), \
         file_deleted_at = CASE WHEN kind = 'import' THEN file_deleted_at ELSE now() END \
         WHERE id = $1 AND status IN ('queued', 'running') RETURNING id",
    )
    .bind(id)
    .fetch_optional(meta)
    .await
    .map_err(db_error)?;
    if hit.is_none() {
        return Ok(None);
    }
    let job = get_job(meta, id).await?;
    notify(meta, &job).await;
    Ok(Some(job))
}

/// 记下「文件已删」。之后不会再删一次。
pub async fn set_file_deleted(meta: &PgPool, id: Uuid) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE mt_meta.job SET file_deleted_at = now() \
         WHERE id = $1 AND file_deleted_at IS NULL",
    )
    .bind(id)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// 这个任务是不是这个人建的（用来判断「上次残留的向导」该不该自动作废）。
pub(crate) async fn get_of_owner(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    user: Uuid,
) -> Result<bool, AppError> {
    let row: Option<(bool,)> =
        sqlx::query_as("SELECT requested_by = $2 FROM mt_meta.job WHERE id = $1")
            .bind(id)
            .bind(user)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_error)?;
    Ok(row.map(|(same,)| same).unwrap_or(false))
}

/// 把一个「还没确认」的导入任务作废（行变 discarded，文件实际删掉后再标记），返回它的存储键，交给调用方删文件。
///
/// 只对 analyzed 生效：那种任务一行都还没写，作废不损失数据。
/// 用在「同一个人上次的向导被关掉 / 页面崩了，又传了新文件」——否则那个残留任务
/// 会在这个 Base 上挡满一整天（合同 §1.2 的 409）。
pub(crate) async fn discard_analyzed_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
) -> Result<Option<String>, AppError> {
    let row: Option<(Option<String>,)> = sqlx::query_as(
        "UPDATE mt_meta.job SET status = 'discarded', finished_at = now() \
         WHERE id = $1 AND status = 'analyzed' RETURNING storage_key",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(row.and_then(|(k,)| k))
}

/// 认领一批排队的任务（SKIP LOCKED：多实例不会拿到同一条）：queued → running。
/// 返回 (任务 id, Base id)。
pub async fn claim_queued(
    meta: &PgPool,
    kind: JobKind,
    limit: i64,
) -> Result<Vec<(Uuid, Option<Uuid>)>, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let rows: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT j.id, j.base_id FROM mt_meta.job j \
         WHERE j.kind = $1 AND j.status = 'queued' ORDER BY j.created_at LIMIT $2 FOR UPDATE SKIP LOCKED",
    )
    .bind(kind.as_str())
    .bind(limit)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    if rows.is_empty() {
        tx.commit().await.map_err(db_error)?;
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = rows.iter().map(|r| r.0).collect();
    sqlx::query("UPDATE mt_meta.job SET status = 'running', started_at = clock_timestamp() WHERE id = ANY($1::uuid[]) AND status = 'queued'")
        .bind(&ids)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    for (id, base_id) in rows.iter().copied() {
        broadcast(meta, base_id, id, kind, JobStatus::Running, None).await;
    }
    Ok(rows)
}

/// 续约独立于进度。单次读写对象或整表事务再久，也不能因 started_at 过早被别的实例误判。
const LEASE: Duration = Duration::from_secs(60);
const RENEW_EVERY: Duration = Duration::from_secs(10);

/// 由独立任务续约，避免大文件的同步计算拖住同一 future 的心跳。
/// JoinSet 随执行方一起释放，调用方因关停或断线退出时也会中止续约。
/// 持续失联时先停止执行，再由任意实例标记超时，避免已失去租约的清理任务继续删文件。
pub async fn with_heartbeat<T>(
    meta: &PgPool,
    id: Uuid,
    work: impl Future<Output = Result<T, AppError>>,
) -> Result<T, AppError> {
    tokio::pin!(work);
    let mut renewal = tokio::task::JoinSet::new();
    let meta = meta.clone();
    renewal.spawn(async move {
        let mut tick = tokio::time::interval(RENEW_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let updated = tokio::time::timeout(LEASE - RENEW_EVERY, async {
                loop {
                    tick.tick().await;
                    match sqlx::query(
                        "UPDATE mt_meta.job SET heartbeat_at = clock_timestamp() WHERE id = $1 AND status = 'running'",
                    )
                    .bind(id)
                    .execute(&meta)
                    .await {
                        Ok(result) => break result.rows_affected(),
                        Err(e) => tracing::warn!(job = %id, error = %e, "任务续约失败，稍后重试"),
                    }
                }
            }).await.map_err(|_| AppError::internal("任务续约超时，已停止执行，请核对已处理的内容"))?;
            if updated == 0 {
                // 被取消或执行方已经更新终态时，让原任务完成清理和通知。
                return match status(&meta, id).await? {
                    Some(JobStatus::Cancelled | JobStatus::Done | JobStatus::Discarded) => Ok(()),
                    _ => Err(AppError::internal("任务已失去执行资格，已停止执行")),
                };
            }
        }
    });
    tokio::select! {
        biased;
        lease = renewal.join_next() => {
            lease.ok_or_else(|| AppError::internal("任务续约已停止"))?
                .map_err(|e| AppError::internal(format!("任务续约异常：{e}")))??;
            work.await
        }
        result = &mut work => result,
    }
}

/// 启动时及运行期间定期回收。任务可能已部分完成，尤其是存储清理，切勿自动重放。
pub async fn fail_stale_running(meta: &PgPool, reason: &str) -> Result<u64, AppError> {
    let expired: Vec<(Uuid, Option<Uuid>, String)> = sqlx::query_as(
        "UPDATE mt_meta.job SET status = 'failed', error = $1, finished_at = now() \
         WHERE status = 'running' AND coalesce(heartbeat_at, started_at, created_at) \
               < now() - make_interval(secs => $2) RETURNING id, base_id, kind",
    )
    .bind(reason)
    .bind(LEASE.as_secs_f64())
    .fetch_all(meta)
    .await
    .map_err(db_error)?;
    for (id, base_id, kind) in &expired {
        if let Some(kind) = JobKind::parse(kind) {
            broadcast(meta, *base_id, *id, kind, JobStatus::Failed, None).await;
        }
    }
    Ok(expired.len() as u64)
}

/// 删掉任务行（同步导出超限时用：任务不留，文件另删）。
pub async fn delete(meta: &PgPool, id: Uuid) -> Result<bool, AppError> {
    let done = sqlx::query("DELETE FROM mt_meta.job WHERE id = $1")
        .bind(id)
        .execute(meta)
        .await
        .map_err(db_error)?;
    Ok(done.rows_affected() > 0)
}

#[derive(Debug)]
pub struct ExpiredFile {
    pub id: Uuid,
    pub storage_key: String,
}

/// 到期该删的结果文件（一次最多一批）。
pub async fn expired_files(
    meta: &PgPool,
    now: DateTime<Utc>,
) -> Result<Vec<ExpiredFile>, AppError> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, storage_key FROM mt_meta.job \
         WHERE storage_key IS NOT NULL AND file_deleted_at IS NULL AND expires_at < $1 \
           AND status NOT IN ('queued', 'running') \
         ORDER BY expires_at LIMIT 500 FOR UPDATE SKIP LOCKED",
    )
    .bind(now)
    .fetch_all(meta)
    .await
    .map_err(db_error)?;
    Ok(rows
        .into_iter()
        .map(|(id, storage_key)| ExpiredFile { id, storage_key })
        .collect())
}

/// 删掉结束得早于 before 的任务行（文件已经不在了的才删，免得留下没人认领的文件）。
pub async fn prune(meta: &PgPool, before: DateTime<Utc>) -> Result<u64, AppError> {
    let done = sqlx::query(
        "DELETE FROM mt_meta.job WHERE id IN ( \
         SELECT id FROM mt_meta.job \
         WHERE finished_at < $1 AND (storage_key IS NULL OR file_deleted_at IS NOT NULL) \
         ORDER BY finished_at LIMIT $2)",
    )
    .bind(before)
    .bind(PRUNE_BATCH)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(done.rows_affected())
}
