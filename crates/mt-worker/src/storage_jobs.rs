//! 系统任务：存储迁移 / 清理（合同 API-M9 §2.4）。
//!
//! 迁移：任务行的 request.from 定源后端，另一个后端是目标。两边的实例都按当时的系统设置建，
//! 和当前生效的是哪个无关（所以可以先把文件搬过去、确认没问题再切）。列出源里的全部对象，逐个：
//! 目标已有且大小一致 → 跳过；否则 open → create 流式拷。进度 / 取消走任务表那套（jobs::set_progress /
//! jobs::status），按 [PROGRESS_EVERY] / [CANCEL_EVERY] 节流，免得几十万个文件时把数据库刷爆。
//!
//! 清理：列出指定后端（必须不是当前生效的，接口和这里都拦）的全部对象，逐个删。
//!
//! [migrate] / [cleanup] 只认传进来的两个实例，测试里拿两个本地目录就能跑全流程；[run] 负责按设置建实例。

use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};

use mt_core::{
    error::{AppError, ErrorCode},
    export::{JobKind, JobProgress, JobStatus},
    settings::{Settings, StorageBackend},
};
use mt_db::{
    Pools,
    jobs::{self, Outcome},
};
use mt_storage::{Storage, StorageEntry};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

/// 进度最多多久报一次（结束时报最后一次）。
const PROGRESS_EVERY: Duration = Duration::from_millis(500);
/// 每处理几个对象看一眼有没有被取消。
const CANCEL_EVERY: i64 = 25;
/// 结果里最多记几条失败原因。
const MAX_ERRORS: usize = 20;

/// 认领到的系统任务：按任务行 + 当前设置建好实例再分派。任务本身失败（源列不出来、配置建不出实例）
/// → 标 failed，原因写进去。
pub async fn run(
    pools: &Pools,
    settings: &Settings,
    id: Uuid,
    kind: JobKind,
) -> Result<(), AppError> {
    let row = jobs::get(&pools.meta, id).await?;
    if row.status != "running" {
        return Ok(());
    }
    let unchanged = row.request["target"] == settings.storage.job_target()
        && row.request["settingsVersion"].is_i64();
    let changed = || {
        AppError::new(
            ErrorCode::ValidationFailed,
            "存储目标已变化或缺少确认信息，未处理文件，请重新确认",
        )
    };
    let ran = match kind {
        JobKind::StorageMigrate if !unchanged => Err(changed()),
        JobKind::StorageMigrate => {
            let from = request_backend(&row, "from");
            match endpoints(settings, from) {
                Err(e) => Err(e),
                Ok((source, target)) => migrate(pools, source, target, id, from).await,
            }
        }
        JobKind::StorageCleanup => {
            let backend = request_backend(&row, "backend");
            if settings.storage.backend == backend {
                Err(AppError::new(
                    ErrorCode::ValidationFailed,
                    "当前生效的就是这个后端，先切到另一个再清理",
                ))
            } else if !unchanged {
                Err(changed())
            } else {
                match mt_storage::from_settings(&settings.storage.with_backend(backend)) {
                    Err(e) => Err(e),
                    Ok(storage) => cleanup(pools, storage, id, backend).await,
                }
            }
        }
        _ => Ok(()),
    };
    if let Err(e) = ran {
        tracing::error!(job = %id, error = %e, "存储任务失败");
        jobs::finish(&pools.meta, id, &Outcome::Failed { error: why(&e) }).await?;
    }
    Ok(())
}

/// （源, 目标）
type StoragePair = (Arc<dyn Storage>, Arc<dyn Storage>);

/// 迁移的两端：from 是源，另一个是目标，都按设置建。
fn endpoints(settings: &Settings, from: StorageBackend) -> Result<StoragePair, AppError> {
    let s = &settings.storage;
    let source: Arc<dyn Storage> = mt_storage::from_settings(&s.with_backend(from))?;
    let target: Arc<dyn Storage> = mt_storage::from_settings(&s.with_backend(from.other()))?;
    Ok((source, target))
}

/// 任务行 request 里存的后端（迁移的 from / 清理的 backend）。
fn request_backend(row: &jobs::Row, field: &str) -> StorageBackend {
    match row.request.get(field).and_then(Value::as_str) {
        Some("s3") => StorageBackend::S3,
        _ => StorageBackend::Local,
    }
}

/// 错误的一句话：消息 + 原因链。
fn why(e: &AppError) -> String {
    let chain = e.source_chain();
    if chain.is_empty() {
        e.message.clone()
    } else {
        format!("{}：{chain}", e.message)
    }
}

/// 迁移：源 → 目标，结果 { migrated, skipped, failed, bytes, total, errors }。
/// 任务必须是 running（认领过）；中途被取消 → 停下，状态保持 cancelled、结果补上。
pub async fn migrate(
    pools: &Pools,
    source: Arc<dyn Storage>,
    target: Arc<dyn Storage>,
    id: Uuid,
    from: StorageBackend,
) -> Result<(), AppError> {
    let to = from.other();
    let entries = source.list().await?;
    let total = entries.len() as i64;
    tracing::info!(
        job = %id, from = %source.describe(), to = %target.describe(), total,
        "开始迁移文件"
    );

    let mut progress = Progress::new(pools, id, total, JobKind::StorageMigrate);
    let (mut migrated, mut skipped, mut failed, mut bytes) = (0i64, 0i64, 0i64, 0i64);
    let mut errors: Vec<Value> = Vec::new();
    for entry in &entries {
        if !progress.alive().await? {
            break;
        }
        match copy_one(source.as_ref(), target.as_ref(), entry).await {
            Ok(None) => skipped += 1,
            Ok(Some(n)) => {
                migrated += 1;
                bytes += n;
            }
            Err(err) => {
                failed += 1;
                if errors.len() < MAX_ERRORS {
                    errors.push(json!({ "key": entry.key, "error": why(&err) }));
                }
            }
        }
        progress.step().await?;
    }
    let result = json!({
        "migrated": migrated, "skipped": skipped, "failed": failed, "bytes": bytes, "total": total,
        "errors": errors, "from": from.as_str(), "to": to.as_str(),
    });
    progress.finish(&result, bytes).await?;
    tracing::info!(job = %id, migrated, skipped, failed, bytes, "迁移结束");
    Ok(())
}

/// 拷一个对象：目标已有且大小一致 → 跳过（None）；源里已经没了也算跳过。返回拷了的字节数。
/// 写到一半出错把目标里的半截删掉。
async fn copy_one(
    source: &dyn Storage,
    target: &dyn Storage,
    e: &StorageEntry,
) -> Result<Option<i64>, AppError> {
    if target.size(&e.key).await? == Some(e.size) {
        return Ok(None);
    }
    let Some(mut reader) = source.open(&e.key).await? else {
        return Ok(None);
    };
    let mut writer = target.create(&e.key).await?;
    let n = match tokio::io::copy(&mut reader, &mut writer).await {
        Ok(n) => n,
        Err(err) => {
            drop(writer);
            let _ = target.delete(&e.key).await;
            return Err(copy_error(&e.key, err));
        }
    };
    if let Err(err) = writer.shutdown().await {
        drop(writer);
        let _ = target.delete(&e.key).await;
        return Err(copy_error(&e.key, err));
    }
    Ok(Some(n as i64))
}

fn copy_error(key: &str, err: std::io::Error) -> AppError {
    AppError::new(ErrorCode::StorageUnavailable, format!("拷贝 {key} 失败"))
        .retryable()
        .with_source(err)
}

/// 清理：列出 storage 里的全部对象逐个删，结果 { deleted, failed, bytes, total, errors }。
pub async fn cleanup(
    pools: &Pools,
    storage: Arc<dyn Storage>,
    id: Uuid,
    backend: StorageBackend,
) -> Result<(), AppError> {
    let entries = storage.list().await?;
    let total = entries.len() as i64;
    tracing::info!(job = %id, target = %storage.describe(), total, "开始清理文件");

    let mut progress = Progress::new(pools, id, total, JobKind::StorageCleanup);
    let (mut deleted, mut failed, mut bytes) = (0i64, 0i64, 0i64);
    let mut errors: Vec<Value> = Vec::new();
    for entry in &entries {
        if !progress.alive().await? {
            break;
        }
        match storage.delete(&entry.key).await {
            Ok(()) => {
                deleted += 1;
                bytes += entry.size as i64;
            }
            Err(err) => {
                failed += 1;
                if errors.len() < MAX_ERRORS {
                    errors.push(json!({ "key": entry.key, "error": why(&err) }));
                }
            }
        }
        progress.step().await?;
    }
    let result = json!({
        "deleted": deleted, "failed": failed, "bytes": bytes, "total": total,
        "errors": errors, "backend": backend.as_str(),
    });
    progress.finish(&result, bytes).await?;
    tracing::info!(job = %id, deleted, failed, bytes, "清理结束");
    Ok(())
}

/// 进度 / 取消的节拍器：数处理了几个，按 [PROGRESS_EVERY] 写进度，按 [CANCEL_EVERY] 看状态。
struct Progress<'a> {
    pools: &'a Pools,
    id: Uuid,
    kind: JobKind,
    processed: i64,
    total: i64,
    last: Instant,
}

impl<'a> Progress<'a> {
    fn new(pools: &'a Pools, id: Uuid, total: i64, kind: JobKind) -> Self {
        Self {
            pools,
            id,
            kind,
            processed: 0,
            total,
            last: Instant::now(),
        }
    }

    fn report(&self) -> Pin<Box<dyn Future<Output = Result<(), AppError>> + Send + '_>> {
        let progress = JobProgress {
            processed: self.processed,
            total: Some(self.total),
        };
        Box::pin(jobs::set_progress(
            &self.pools.meta,
            self.id,
            None,
            self.kind,
            progress,
        ))
    }

    /// 还在 running 才继续；被取消（或行没了）→ false。开头和每 [CANCEL_EVERY] 个看一次。
    async fn alive(&mut self) -> Result<bool, AppError> {
        if self.kind != JobKind::StorageCleanup && self.processed % CANCEL_EVERY != 0 {
            return Ok(true);
        }
        if self.processed == 0 {
            self.report().await?;
        }
        Ok(jobs::status(&self.pools.meta, self.id).await? == Some(JobStatus::Running))
    }

    async fn step(&mut self) -> Result<(), AppError> {
        self.processed += 1;
        if self.last.elapsed() >= PROGRESS_EVERY {
            self.report().await?;
            self.last = Instant::now();
        }
        Ok(())
    }

    /// 结束：还在 running → done；已经被取消 → 状态不变，只补结果。
    async fn finish(&mut self, result: &Value, size: i64) -> Result<(), AppError> {
        self.report().await?;
        if jobs::status(&self.pools.meta, self.id).await? == Some(JobStatus::Cancelled) {
            jobs::finish_cancelled(&self.pools.meta, self.id, result.clone()).await
        } else {
            jobs::finish(
                &self.pools.meta,
                self.id,
                &Outcome::Done {
                    result: result.clone(),
                    size,
                },
            )
            .await
        }
    }
}
