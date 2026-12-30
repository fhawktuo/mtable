//! mt-worker：进程内的后台循环。
//!
//! 三件事，各一个循环、共用一个关停信号：
//!
//!   1. drain：把变更缓冲算成变更历史与事件流（技术方案 §5、D9），并在同一事务里给出站 Webhook 扇出待投递记录；
//!   2. deliver：把到点的 Webhook 投递发出去（合同 docs/API-M3.md §3），按配置重试。
//!
//!   3. automate：执行自动化（到点的节拍、认领排队的运行），见 executor.rs；
//!
//!   4. jobs：认领排队的导出任务并跑完（合同 docs/API-M5.md §2），完了给发起人发通知；
//!      存储迁移 / 清理也是任务（系统任务，不挂 Base，合同 API-M9 §2.4），见 storage_jobs.rs；
//!
//!   5. clean：按保留期清理过期的历史、投递日志、运行日志、站内通知、导入导出任务行、LLM 调用记录，
//!      以及到期该删的结果文件（文件存储由 mt-server 交给接口和 worker 共用）；
//!
//! 约束（技术方案 §6）：与 mt-api 互不引用，都只依赖 mt-core + mt-db（+ 文件存储 mt-storage）。

mod executor;
pub use executor::{run_once, tick};
pub mod anchors;
mod daily;
mod daily_pdf;
pub use daily_pdf::report_pdf_issue;
pub mod form_receipts;
pub mod notification_delivery;
pub mod storage_jobs;

use std::{sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use mt_core::audit::{AuditHandle, RECONCILE_LIMIT, ReconcileReport};
use mt_core::error::AppError;
use mt_core::export::ExportLimits;
use mt_core::settings::Settings;
use mt_core::settings::SettingsHandle;
use mt_core::webhook::{OutgoingRequest, TemplateCtx, build_request, classify, sign};
use mt_db::trash;
use mt_db::{
    Pools, audit, automations, exports, files, history, imports, jobs, llm_calls, mcp_calls,
    notifications, tables, webhooks,
};
use mt_storage::{Storage, StorageHandle};
use tokio::sync::watch;

/// 缓冲空时的轮询间隔：决定了「保存后多久能在历史里看到」，100ms 人感知不到。
const IDLE: Duration = Duration::from_millis(100);
/// 没有到点的投递时的轮询间隔：点「发送测试」后几秒内要有结果。
const DELIVER_IDLE: Duration = Duration::from_millis(200);
/// 数据库出错后的退避：别在故障时打满日志，也别紧贴着重试。
const BACKOFF: Duration = Duration::from_secs(2);
/// 多久清一次过期历史、事件流与投递日志。
const PRUNE_EVERY: Duration = Duration::from_secs(10 * 60);
/// 一次 Webhook 请求的上限（说明书 §2.11.3）。
const DELIVER_TIMEOUT: Duration = Duration::from_secs(10);
/// 审计链多久增量校验一次（方案 docs/审计日志与防篡改方案.md §4）：新入链的行几秒内就对一遍。
const AUDIT_TICK: Duration = Duration::from_secs(10);

/// 对账多久跑一次（方案 §10）：记录的 version 对变更历史行数。
const RECONCILE_EVERY: Duration = Duration::from_secs(10 * 60);

/// 没有排队的导出任务时的轮询间隔：点了「导出」到进度条开始动，最多这么久。
const JOBS_IDLE: Duration = Duration::from_millis(300);
/// worker 用到的几项参数：从系统设置里取的一份快照（合同 API-M9 §3.4），每一轮循环重新取，
/// 所以页面上改了保留期、批量、时区，下一轮就生效。
#[derive(Debug, Clone)]
pub struct WorkerConfig {
    /// 一轮最多处理多少行缓冲（automation.drainBatch，默认 200）。
    pub drain_batch: i64,
    /// 变更历史保留多久（retention.historyDays，默认 730 天 = 说明书 §2.15 的 24 个月）。
    pub revision_retention: Duration,
    /// 事件流保留多久（retention.eventDays，默认 7 天）。
    pub event_retention: Duration,
    /// Webhook 投递日志保留多久（retention.deliveryDays，默认 30 天）。
    pub delivery_retention: Duration,
    /// 一轮最多并发发多少条投递（automation.deliverBatch，默认 20）。
    pub deliver_batch: usize,
    /// 服务端时区：定时自动化的节拍、条件里的「今天」都按它算（general.defaultTz）。
    pub tz: Tz,
    /// 自动化运行日志保留多久（retention.runDays，默认 30 天）。
    pub run_retention: Duration,
    /// 一轮最多同时跑多少条自动化运行（automation.runBatch，默认 20）。
    pub run_batch: usize,
    /// 站内通知保留多久（retention.notificationDays，默认 90 天）。
    pub notification_retention: Duration,
    /// 导入 / 导出任务行保留多久（retention.jobDays，默认 365 天）。
    pub job_retention: Duration,
    /// 导出的上限（importExport.export*）：worker 用 max_rows 当异步导出的行数上限。
    pub export_limits: ExportLimits,
    /// 上传后多久还没挂上单元格算没人要（retention.fileOrphanHours，默认 24 小时）。
    pub file_orphan_after: Duration,
    /// 没人要的附件软删后多久物理删除（retention.fileDays，默认 30 天）。
    pub file_retention: Duration,
    /// 回收站里的东西放多久（retention.trashDays，默认 30 天）：早于它的按记录 → 字段 → 视图 → 表 → Base 彻底删除。
    pub trash_retention: Duration,
    /// LLM 调用记录放多久（retention.llmCallDays，默认 730 天）；0 = 永不清理（None）。
    /// 它是训练数据，保留期独立于自动化 / 导入运行日志。
    pub llm_call_retention: Option<Duration>,
    /// MCP 调用审计放多久（retention.mcpCallDays，默认 90 天）；0 = 永不清理（None）。
    pub mcp_call_retention: Option<Duration>,
    /// 审计主锚点（audit.sinks.objectLock）开了的时候，到期的历史 / 调用记录先归档进去再删（方案 §7）；None = 只删。
    pub audit_object_lock: Option<mt_core::settings::ObjectLockSettings>,
}

/// 没人要的附件多久后软删
pub const DEFAULT_FILE_ORPHAN_HOURS: i64 = 24;
/// 软删的附件保留多久
pub const DEFAULT_FILE_RETENTION_DAYS: i64 = 30;
/// 一轮最多物理删多少个附件
const FILE_PURGE_BATCH: i64 = 500;

fn days(d: i64) -> Duration {
    Duration::from_secs((d.max(1) * 86_400) as u64)
}

fn days_or_never(d: i64) -> Option<Duration> {
    (d > 0).then(|| Duration::from_secs((d * 86_400) as u64))
}

impl WorkerConfig {
    /// 从当前设置取一份快照。设置已经校验过（正整数、时区合法），这里只做兜底，不再报错。
    pub fn from_settings(s: &Settings) -> Self {
        let r = &s.retention;
        Self {
            drain_batch: s.automation.drain_batch.max(1),
            revision_retention: days(r.history_days),
            event_retention: days(r.event_days),
            delivery_retention: days(r.delivery_days),
            deliver_batch: s.automation.deliver_batch.max(1) as usize,
            tz: s.tz(),
            run_retention: days(r.run_days),
            run_batch: s.automation.run_batch.max(1) as usize,
            notification_retention: days(r.notification_days),
            job_retention: days(r.job_days),
            export_limits: s.export_limits(),
            file_orphan_after: Duration::from_secs((r.file_orphan_hours.max(1) * 3600) as u64),
            file_retention: days(r.file_days),
            trash_retention: days(r.trash_days),
            llm_call_retention: days_or_never(r.llm_call_days),
            audit_object_lock: s
                .audit
                .sinks
                .object_lock
                .enabled
                .then(|| s.audit.sinks.object_lock.clone()),
            mcp_call_retention: days_or_never(r.mcp_call_days),
        }
    }
}

/// 后台主循环：drain 变更缓冲 → 按间隔清理过期数据 → 小睡 → 再来；Webhook 投递在旁边另起一个循环。
///
/// `shutdown` 变成 true（或发送端被丢掉）就退出。正在处理的那一轮事务被中断时整体回滚，
/// 缓冲还在，下次启动接着算（至少一次）。返回前不保证把缓冲清空。
pub async fn run(
    pools: Arc<Pools>,
    settings: Arc<SettingsHandle>,
    storage: Arc<StorageHandle>,
    audit: AuditHandle,
    shutdown: watch::Receiver<bool>,
) {
    let recovery = tokio::spawn(recovery_loop(
        Arc::clone(&pools),
        shutdown.clone(),
        Duration::from_secs(15),
    ));
    let deliver = tokio::spawn(deliver_loop(
        Arc::clone(&pools),
        Arc::clone(&settings),
        shutdown.clone(),
    ));
    let reports = tokio::spawn(report_loop(
        Arc::clone(&pools),
        Arc::clone(&settings),
        shutdown.clone(),
    ));
    let autos = tokio::spawn(automation_loop(
        Arc::clone(&pools),
        Arc::clone(&settings),
        shutdown.clone(),
    ));
    let jobs_task = tokio::spawn(jobs_loop(
        Arc::clone(&pools),
        Arc::clone(&settings),
        Arc::clone(&storage),
        shutdown.clone(),
    ));
    let anchor_task = tokio::spawn(anchors::anchor_loop(
        Arc::clone(&pools),
        Arc::clone(&settings),
        Arc::clone(&audit),
        shutdown.clone(),
    ));
    let audit_task = tokio::spawn(audit_loop(
        Arc::clone(&pools),
        Arc::clone(&settings),
        audit,
        shutdown.clone(),
    ));
    drain_loop(&pools, &settings, &storage, shutdown).await;
    // 投递循环看的是同一个关停信号；等它把手上的发完（最多再等一个超时）
    let _ = deliver.await;
    let _ = reports.await;
    let _ = autos.await;
    let _ = jobs_task.await;
    let _ = recovery.await;
    let _ = audit_task.await;
    let _ = anchor_task.await;
    tracing::info!("worker stopped");
}

async fn drain_loop(
    pools: &Pools,
    settings: &SettingsHandle,
    storage: &StorageHandle,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut pruned_at = tokio::time::Instant::now();
    tracing::info!(
        batch = settings.get().automation.drain_batch,
        "worker started"
    );
    loop {
        if *shutdown.borrow() {
            break;
        }
        // 同一轮的变更处理、保留期清理、休眠判断使用同一份配置。
        let cfg = WorkerConfig::from_settings(&settings.get());
        let n = tokio::select! {
            _ = shutdown.changed() => break,
            n = history::drain_once(&pools.meta, cfg.drain_batch, cfg.tz) => n,
        };
        let n = match n {
            Ok(n) => n,
            Err(e) => {
                tracing::error!(error = %e, "变更缓冲处理失败，稍后重试");
                if sleep(&mut shutdown, BACKOFF).await {
                    break;
                }
                continue;
            }
        };
        if pruned_at.elapsed() >= PRUNE_EVERY {
            pruned_at = tokio::time::Instant::now();
            let storage = storage.current();
            prune(pools, storage.as_ref(), &cfg).await;
        }
        // 取满了一批说明缓冲里可能还有：紧接着再来一轮，不用等
        let wait = if n as i64 >= cfg.drain_batch {
            Duration::ZERO
        } else if n == 0 {
            IDLE
        } else {
            Duration::from_millis(20)
        };
        if sleep(&mut shutdown, wait).await {
            break;
        }
    }
}

/// 审计链（方案 §4）：启动时全量校验一遍（大库上要一会儿，所以在旁边跑不挡别的循环），
/// 之后每 [AUDIT_TICK] 增量校验新入链的行；结果放进句柄给页面「系统设置 → 审计」看。
/// 锚点循环（anchors.rs）另起一个任务，两者通过同一个句柄各写各的字段。
async fn audit_loop(
    pools: Arc<Pools>,
    settings: Arc<SettingsHandle>,
    audit: AuditHandle,
    mut shutdown: watch::Receiver<bool>,
) {
    let started = tokio::time::Instant::now();
    let mut integrity_alerted = false;
    run_reconcile(&pools, &settings, &audit).await;
    match run_verify(&pools, &settings, &audit, true).await {
        Ok(true) => {
            tracing::info!(
                elapsed_ms = started.elapsed().as_millis() as u64,
                "审计链全量校验通过"
            )
        }
        Ok(false) => {
            tracing::error!("审计链校验发现断点，见系统设置 → 审计");
            integrity_alert(&settings, &audit, &mut integrity_alerted).await;
        }
        Err(e) => tracing::error!(error = %e, "审计链全量校验失败"),
    }
    let mut reconciled_at = tokio::time::Instant::now();
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            _ = tokio::time::sleep(AUDIT_TICK) => {}
        }
        if *shutdown.borrow() {
            break;
        }
        match run_verify(&pools, &settings, &audit, false).await {
            Ok(_) => integrity_alert(&settings, &audit, &mut integrity_alerted).await,
            Err(e) => tracing::warn!(error = %e, "审计链增量校验失败"),
        }
        if reconciled_at.elapsed() >= RECONCILE_EVERY {
            reconciled_at = tokio::time::Instant::now();
            run_reconcile(&pools, &settings, &audit).await;
        }
    }
}

/// 同一次异常只通知一次。发送失败在下一轮重试，恢复后再次异常可重新通知。
async fn integrity_alert(settings: &SettingsHandle, audit: &AuditHandle, alerted: &mut bool) {
    let status = audit.load();
    if status.ok {
        *alerted = false;
        return;
    }
    let cfg = settings.get();
    if *alerted || !cfg.audit.sinks.dingtalk.enabled {
        return;
    }
    match anchors::notify_integrity_failure(&cfg, &status, None).await {
        Ok(()) => *alerted = true,
        Err(e) => tracing::warn!(error = %e, "审计校验告警发送失败"),
    }
}

/// 对账一次（方案 §10）：只看保留期内建的记录；结果写进句柄的 `reconcile`，链状态不动。
async fn run_reconcile(pools: &Pools, settings: &SettingsHandle, audit: &AuditHandle) {
    let cfg = WorkerConfig::from_settings(&settings.get());
    let since = match cfg.revision_retention {
        d if d == Duration::ZERO => DateTime::<Utc>::MIN_UTC,
        d => Utc::now() - chrono::Duration::from_std(d).expect("保留期换算成 chrono 时长"),
    };
    let report = match audit::reconcile(&pools.ddl, since, RECONCILE_LIMIT).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, "审计对账失败");
            ReconcileReport::failed(e.to_string())
        }
    };
    if report.gap_total > 0 {
        tracing::error!(
            gaps = report.gap_total,
            records = report.records,
            "审计对账发现记录的 version 和变更历史对不上"
        );
    }
    audit.rcu(|current| {
        let mut st = (**current).clone();
        st.reconcile = Some(report.clone());
        Arc::new(st)
    });
}

/// 跑一次校验并写进句柄；返回是否全部通过。校验本身失败时把错误写进状态，链状态留上一次的。
async fn run_verify(
    pools: &Pools,
    settings: &SettingsHandle,
    audit: &AuditHandle,
    full: bool,
) -> Result<bool, AppError> {
    let cutoffs = audit::Cutoffs::from_settings(&settings.get(), Utc::now());
    let prev = audit.load();
    match audit::verify_all(&pools.ddl, &prev, full, &cutoffs).await {
        Ok(status) => {
            let ok = status.ok;
            audit.rcu(|current| {
                let mut status = status.clone();
                status.carry_over(current);
                Arc::new(status)
            });
            Ok(ok)
        }
        Err(e) => {
            audit.rcu(|current| {
                let mut st = (**current).clone();
                st.error = Some(e.to_string());
                Arc::new(st)
            });
            Err(e)
        }
    }
}

async fn prune(pools: &Pools, storage: &dyn Storage, cfg: &WorkerConfig) {
    let now: DateTime<Utc> = Utc::now();
    let ago = |d: Duration| now - chrono::Duration::from_std(d).expect("保留期换算成 chrono 时长");
    // 到期的审计日志（变更历史 / 模型调用 / MCP 调用）先归档再删（方案 §7）。主锚点开了但建不出归档目标 →
    // 这一轮不碰这几张表（宁可留着），别的清理照常；没开主锚点就只 release 再删。
    let sink = match &cfg.audit_object_lock {
        Some(ol) => match mt_storage::AnchorStore::from_settings(ol) {
            Ok(store) => Some(store),
            Err(e) => {
                tracing::error!(error = %e, "审计归档桶配置不对，这一轮不清理到期的历史和调用记录");
                None
            }
        },
        None => None,
    };
    let audit_prune_ready = cfg.audit_object_lock.is_none() || sink.is_some();
    let sink = sink.as_ref().map(anchors::SinkArchiver);
    let archiver: Option<&dyn mt_db::audit::Archiver> =
        sink.as_ref().map(|s| s as &dyn mt_db::audit::Archiver);
    if audit_prune_ready {
        match history::prune_with(
            &pools.meta,
            ago(cfg.revision_retention),
            ago(cfg.event_retention),
            archiver,
        )
        .await
        {
            Ok(p) if p.revisions + p.events > 0 => {
                tracing::info!(revisions = p.revisions, events = p.events, "过期历史已清理")
            }
            Ok(_) => {}
            Err(e) => tracing::error!(error = %e, "过期历史清理失败"),
        }
    }
    // 一次最多删一批；积压很多时下一轮再清
    if let Err(e) = webhooks::prune(&pools.meta, ago(cfg.delivery_retention)).await {
        tracing::error!(error = %e, "过期 Webhook 投递日志清理失败");
    }
    if let Err(e) = automations::prune(&pools.meta, ago(cfg.run_retention)).await {
        tracing::error!(error = %e, "过期自动化运行日志清理失败");
    }
    if let Err(e) = notifications::prune(&pools.meta, ago(cfg.notification_retention)).await {
        tracing::error!(error = %e, "过期站内通知清理失败");
    }
    // 可撤销动作只保留 24 小时（C1）：到期连同明细一起删，明细里的 undo_version 不再参与连续撤销链
    let undo_ttl = std::time::Duration::from_secs(
        u64::try_from(mt_core::undo::UNDO_TTL_HOURS * 3600).unwrap_or(u64::MAX),
    );
    if let Err(e) = mt_db::undo::prune(&pools.meta, ago(undo_ttl)).await {
        tracing::error!(error = %e, "过期撤销动作清理失败");
    }
    if let Err(e) =
        mt_db::notification_deliveries::prune(&pools.meta, ago(cfg.notification_retention)).await
    {
        tracing::error!(error = %e, "过期外发通知清理失败");
    }
    if let Err(e) = mt_db::form_receipts::prune(&pools.meta, ago(cfg.notification_retention)).await
    {
        tracing::error!(error = %e, "过期表单回执清理失败");
    }
    // T3 入站收件：按端点各自的保留期（expires_at）删
    if let Err(e) = mt_db::hook_endpoints::prune(&pools.meta, now).await {
        tracing::error!(error = %e, "过期入站 Webhook 收件清理失败");
    }
    // 到期的结果文件先删文件再记一笔；删不掉的下一轮再来
    match jobs::expired_files(&pools.meta, now).await {
        Ok(files) if files.is_empty() => {}
        Ok(files) => {
            let total = files.len();
            let mut gone = 0;
            for f in files {
                match storage.delete(&f.storage_key).await {
                    Ok(()) => {
                        gone += 1;
                        if let Err(e) = jobs::set_file_deleted(&pools.meta, f.id).await {
                            tracing::error!(job = %f.id, error = %e, "记录「文件已删」失败");
                        }
                    }
                    Err(e) => {
                        tracing::warn!(job = %f.id, error = %e, "到期文件删除失败，下一轮再试")
                    }
                }
            }
            tracing::info!(deleted = gone, total, "过期的导入导出文件已清理");
        }
        Err(e) => tracing::error!(error = %e, "找到期的导入导出文件失败"),
    }
    if let Err(e) = jobs::prune(&pools.meta, ago(cfg.job_retention)).await {
        tracing::error!(error = %e, "过期导入导出任务清理失败");
    }
    if let Err(e) = mt_db::import_plans::prune(&pools.meta, ago(cfg.job_retention)).await {
        tracing::error!(error = %e, "过期导入方案运行清理失败");
    }
    // LLM 调用记录是训练数据，保留期独立；0 = 永不清理
    if let Some(d) = cfg.llm_call_retention.filter(|_| audit_prune_ready) {
        match llm_calls::prune_with(&pools.meta, ago(d), archiver).await {
            Ok(0) => {}
            Ok(n) => tracing::info!(deleted = n, "过期 LLM 调用记录已清理"),
            Err(e) => tracing::error!(error = %e, "过期 LLM 调用记录清理失败"),
        }
    }
    // MCP 调用审计
    if let Some(d) = cfg.mcp_call_retention.filter(|_| audit_prune_ready) {
        match mcp_calls::prune_with(&pools.meta, ago(d), archiver).await {
            Ok(0) => {}
            Ok(n) => tracing::info!(deleted = n, "过期 MCP 调用记录已清理"),
            Err(e) => tracing::error!(error = %e, "过期 MCP 调用记录清理失败"),
        }
    }
    // 附件：没人引用的软删；软删到期的物理删（合同 API-M5 §3.2）
    match files::soft_delete_orphans(&pools.meta, ago(cfg.file_orphan_after)).await {
        Ok((unused, dangling)) => {
            if unused + dangling > 0 {
                tracing::info!(unused, dangling, "没人引用的附件已标记删除");
            }
        }
        Err(e) => tracing::error!(error = %e, "清理没人引用的附件失败"),
    }
    match files::due_for_purge(&pools.meta, ago(cfg.file_retention), FILE_PURGE_BATCH).await {
        Ok(list) if !list.is_empty() => {
            let mut gone = Vec::new();
            for f in &list {
                match storage.delete(&f.storage_key).await {
                    Ok(()) => gone.push(f.id),
                    Err(e) => {
                        tracing::warn!(file = %f.id, error = %e, "到期附件删除失败，下一轮再试")
                    }
                }
            }
            let total = list.len();
            match files::purge(&pools.meta, &gone).await {
                Ok(n) => tracing::info!(deleted = n, total, "到期的附件已物理删除"),
                Err(e) => tracing::error!(error = %e, "删附件登记行失败"),
            }
        }
        Ok(_) => {}
        Err(e) => tracing::error!(error = %e, "找到期的附件失败"),
    }
    // 回收站到期清理（合同 §4.4）：顺序是记录 → 字段 → 视图 → 表 → Base，先孩子后父亲
    match trash::purge_expired(
        pools,
        storage,
        ago(cfg.trash_retention),
        mt_core::trash::DEFAULT_PRUNE_BATCH,
    )
    .await
    {
        Ok(p) if p.records + p.fields + p.views + p.tables + p.bases + p.failed > 0 => {
            tracing::info!(
                records = p.records,
                fields = p.fields,
                views = p.views,
                tables = p.tables,
                bases = p.bases,
                failed = p.failed,
                "回收站到期的东西已彻底删除"
            )
        }
        Ok(_) => {}
        Err(e) => tracing::error!(error = %e, "回收站到期清理失败"),
    }
}

/// 独立于 jobs_loop：本实例正在迁移大文件时，也要能回收其他实例留下的任务。
async fn recovery_loop(pools: Arc<Pools>, mut shutdown: watch::Receiver<bool>, interval: Duration) {
    while !*shutdown.borrow() {
        match jobs::fail_stale_running(
            &pools.meta,
            "执行中断，请先核对目标及已处理的记录或文件，再决定是否重新发起",
        )
        .await
        {
            Ok(0) => {}
            Ok(n) => tracing::info!(stale = n, "已将失去心跳的任务标记为失败"),
            Err(e) => tracing::warn!(error = %e, "回收超时任务失败"),
        }
        if sleep(&mut shutdown, interval).await {
            break;
        }
    }
}

/// 导入 / 导出任务循环：认领一个排队的 → 跑完 → 再看下一个。一次只跑一个：都是 IO 大户，排着来就够。
/// 被关停信号打断时任务停在 running，租约到期由 [recovery_loop] 收尾。
async fn jobs_loop(
    pools: Arc<Pools>,
    settings: Arc<SettingsHandle>,
    storage: Arc<StorageHandle>,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        if *shutdown.borrow() {
            break;
        }
        let snapshot = settings.get();
        let cfg = WorkerConfig::from_settings(&snapshot);
        let storage = storage.current();
        let ran = tokio::select! {
            _ = shutdown.changed() => break,
            r = run_one_job(&pools, storage.as_ref(), &cfg, &snapshot) => r,
        };
        match ran {
            // 刚跑完一个：可能还排着，紧接着看
            Ok(true) => continue,
            Ok(false) => {
                if sleep(&mut shutdown, JOBS_IDLE).await {
                    break;
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "任务认领失败，稍后重试");
                if sleep(&mut shutdown, BACKOFF).await {
                    break;
                }
            }
        }
    }
}

/// 认领并跑一个排队的任务（先导出、后导入）。返回有没有跑到（没有排队的 = false）。
/// 跑失败时 run 已经把任务标成 failed、文件删了，这里只记日志。
async fn run_one_job(
    pools: &Pools,
    storage: &dyn Storage,
    cfg: &WorkerConfig,
    settings: &Settings,
) -> Result<bool, AppError> {
    let started = std::time::Instant::now();
    // 系统任务（存储迁移 / 清理）先：一个实例一次只跑一个，而且不常有
    for kind in [
        mt_core::export::JobKind::StorageMigrate,
        mt_core::export::JobKind::StorageCleanup,
    ] {
        let claimed = jobs::claim_queued(&pools.meta, kind, 1).await?;
        if let Some((id, _)) = claimed.first().copied() {
            match jobs::with_heartbeat(
                &pools.meta,
                id,
                storage_jobs::run(pools, settings, id, kind),
            )
            .await
            {
                Ok(()) => tracing::info!(
                    job = %id,
                    ms = started.elapsed().as_millis() as u64,
                    "存储任务完成"
                ),
                Err(e) => tracing::error!(job = %id, error = %e, "存储任务收尾失败"),
            }
            return Ok(true);
        }
    }
    let claimed = jobs::claim_queued(&pools.meta, mt_core::export::JobKind::Export, 1).await?;
    if let Some((id, _)) = claimed.first().copied() {
        match exports::run(pools, storage, id, cfg.tz, cfg.export_limits.max_rows, true).await {
            Ok(ran) => tracing::info!(
                job = %id,
                rows = ran.rows,
                size = ran.size,
                ms = started.elapsed().as_millis() as u64,
                "异步导出完成"
            ),
            Err(e) => tracing::error!(job = %id, error = %e, "异步导出失败"),
        }
        return Ok(true);
    }
    let claimed = jobs::claim_queued(&pools.meta, mt_core::export::JobKind::Import, 1).await?;
    if let Some((id, _)) = claimed.first().copied() {
        match imports::run(pools, storage, id, cfg.tz, true).await {
            Ok(job) => tracing::info!(
                job = %id,
                rows = job.rows,
                ms = started.elapsed().as_millis() as u64,
                "异步导入完成"
            ),
            Err(e) => tracing::error!(job = %id, error = %e, "异步导入失败"),
        }
        return Ok(true);
    }
    Ok(false)
}

/// 日报单独运行，邮件超时不阻塞 Webhook 和普通通知。
async fn report_loop(
    pools: Arc<Pools>,
    settings: Arc<SettingsHandle>,
    mut shutdown: watch::Receiver<bool>,
) {
    while !*shutdown.borrow() {
        let current = settings.get();
        // 单实例一次最多一个渲染任务。有积压时立即处理下一份，空闲或失败时退避。
        match daily::tick(&pools, &current.notifications).await {
            Ok(true) if shutdown.has_changed().is_ok() => continue,
            Ok(true) => break,
            Ok(false) => {}
            Err(err) => tracing::warn!(error=%err,"日报任务失败"),
        }
        if sleep(&mut shutdown, Duration::from_secs(15)).await {
            break;
        }
    }
}

/// Webhook 投递循环：认领到点的 → 并发发 → 写回结果。发送很慢（最多 10 秒一条），所以不放在 drain 循环里。
/// 外发通知（API-M4 §6）和表单回执（X2）也在这条循环里一起排空。
async fn deliver_loop(
    pools: Arc<Pools>,
    settings: Arc<SettingsHandle>,
    mut shutdown: watch::Receiver<bool>,
) {
    let client = match http_client() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(error = %e, "HTTP 客户端构建失败，Webhook 投递停用");
            return;
        }
    };
    loop {
        if *shutdown.borrow() {
            break;
        }
        let current = settings.get();
        let sent = tokio::select! {
            _ = shutdown.changed() => break,
            r = deliver_once(&pools, &client, settings.get().automation.deliver_batch.max(1) as usize) => r,
        };
        let sent = match sent {
            Ok(n) => n,
            Err(e) => {
                tracing::error!(error = %e, "Webhook 投递认领失败，稍后重试");
                if sleep(&mut shutdown, BACKOFF).await {
                    break;
                }
                continue;
            }
        };
        if let Some(sender) = mt_notify::push::Sender::configured()
            && let Ok(Some((endpoint, generation))) =
                mt_db::notifications::claim_push(&pools.meta).await
        {
            let status = sender.send(&client, &endpoint).await;
            if mt_db::notifications::finish_push(&pools.meta, &endpoint, generation, status)
                .await
                .is_err()
            {
                tracing::warn!("设备推送状态保存失败");
            }
        }
        let external = notification_delivery::deliver_once(
            &pools,
            &client,
            &current.notifications,
            current.automation.deliver_batch.max(1) as usize,
        )
        .await;
        let external = match external {
            Ok(n) => n,
            Err(e) => {
                tracing::error!(error=%e, "通知投递认领失败，稍后重试");
                0
            }
        };
        let receipts = form_receipts::deliver_once(
            &pools,
            &current.notifications,
            current.automation.deliver_batch.max(1) as usize,
        )
        .await;
        let receipts = match receipts {
            Ok(n) => n,
            Err(e) => {
                tracing::error!(error=%e, "表单回执认领失败，稍后重试");
                0
            }
        };
        if sent == 0 && external == 0 && receipts == 0 && sleep(&mut shutdown, DELIVER_IDLE).await {
            break;
        }
    }
}

/// 自动化循环：看节拍、认领排队的运行、执行。HTTP 最多 10 秒一条，所以同样不放在 drain 循环里。
async fn automation_loop(
    pools: Arc<Pools>,
    settings: Arc<SettingsHandle>,
    mut shutdown: watch::Receiver<bool>,
) {
    let client = match http_client() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(error = %e, "HTTP 客户端构建失败，自动化执行停用");
            return;
        }
    };
    // 启动后第一轮就看一次节拍
    let mut last_tick = tokio::time::Instant::now() - executor::TICK_EVERY;
    loop {
        if *shutdown.borrow() {
            break;
        }
        let current = settings.get();
        let cfg = WorkerConfig::from_settings(&current);
        let due = last_tick.elapsed() >= executor::TICK_EVERY;
        if due {
            last_tick = tokio::time::Instant::now();
        }
        let done = tokio::select! {
            _ = shutdown.changed() => break,
            r = executor::tick(
                &pools,
                &client,
                cfg.tz,
                cfg.run_batch,
                due,
                current.model_policy(),
                current.notifications.clone(),
            ) => r,
        };
        let (queued, ran) = match done {
            Ok(n) => n,
            Err(e) => {
                tracing::error!(error = %e, "自动化执行这一轮失败，稍后重试");
                if sleep(&mut shutdown, BACKOFF).await {
                    break;
                }
                continue;
            }
        };
        // 没活干的一轮不记日志，有活才留一条 debug
        if queued + ran > 0 {
            tracing::debug!(queued, ran, "automation tick");
        }
        if queued + ran == 0 && sleep(&mut shutdown, executor::RUN_IDLE).await {
            break;
        }
    }
}

/// 发 Webhook 用的 HTTP 客户端：10 秒超时、不跟 3xx、UA 带版本号。
pub fn http_client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .timeout(DELIVER_TIMEOUT)
        .user_agent(concat!("mtable/", env!("CARGO_PKG_VERSION")))
        // 3xx 当失败记下来：目标地址配错（比如该用 https）时用户能在日志里看见
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

/// 认领一批到点的投递、并发发完、把结果写回。返回处理了几条（含被作废的 skipped）。
pub async fn deliver_once(
    pools: &Pools,
    client: &reqwest::Client,
    batch: usize,
) -> Result<usize, AppError> {
    let batch = webhooks::claim_due(&pools.meta, batch as i64).await?;
    let n = batch.len();
    if n == 0 {
        return Ok(0);
    }
    let mut sends = tokio::task::JoinSet::new();
    for c in batch {
        let client = client.clone();
        let pools = pools.clone();
        sends.spawn(async move {
            let result = send(&client, &pools, c).await;
            if let Err(e) = webhooks::finish(&pools.meta, &result).await {
                tracing::error!(delivery = %result.id, error = %e, "Webhook 投递结果写回失败");
            }
            // 成功的投递也留一条 debug（方案 §4.2 g）；response_body 不记
            tracing::debug!(
                delivery = %result.id,
                outcome = ?result.outcome,
                status = result.response_status,
                attempt = result.attempts,
                ms = result.ms,
                error = result.error.as_deref(),
                "webhook delivery finished"
            );
        });
    }
    // 发送任务 panic 时那条投递停在 sending，两分钟后由 claim_due 退回 pending 重发
    while let Some(joined) = sends.join_next().await {
        if let Err(e) = joined {
            tracing::error!(error = %e, "Webhook 投递任务异常退出");
        }
    }
    Ok(n)
}

/// 发一条：套模板 → 加 X-Mt-* 与签名 → 发 → 把结果整理成 [webhooks::DeliveryResult]。
async fn send(
    client: &reqwest::Client,
    pools: &Pools,
    c: webhooks::Claimed,
) -> webhooks::DeliveryResult {
    let started = std::time::Instant::now();
    if let Some(user) = c.created_by
        && let Err(error) = mt_db::permissions::check_executor(&pools.meta, c.base_id, user).await
    {
        return webhooks::DeliveryResult {
            id: c.id,
            attempts: c.attempts,
            retries: c.retries,
            request: OutgoingRequest {
                method: c.method,
                url: c.url,
                headers: Default::default(),
                body: String::new(),
            },
            response_status: None,
            response_body: None,
            error: Some(error.message),
            ms: None,
            outcome: mt_core::webhook::Outcome::Permanent,
        };
    }
    // 字段清单只为了模板里把选项 id 显示成名字；表删了就取不到，占位符退化成原始值
    let schema = tables::load_schema(&pools.meta, c.table_id).await.ok();
    let mut requests =
        std::collections::HashMap::<uuid::Uuid, std::collections::HashSet<uuid::Uuid>>::new();
    if let (Some(schema), Some(template)) = (&schema, &c.body_template) {
        for field in &schema.fields {
            let Some((target, _, _)) = field.link_options() else {
                continue;
            };
            if !template.contains(&field.id.to_string()) {
                continue;
            }
            for side in ["after", "before"] {
                if let Some(ids) = c
                    .payload
                    .get(side)
                    .and_then(|v| v.get("data"))
                    .and_then(|v| v.get(field.id.to_string()))
                    .and_then(serde_json::Value::as_array)
                {
                    requests
                        .entry(target)
                        .or_default()
                        .extend(ids.iter().filter_map(|v| {
                            v.as_str().and_then(|s| uuid::Uuid::parse_str(s).ok())
                        }));
                }
            }
        }
    }
    let labels = match mt_db::links::display_labels(pools, &requests, chrono_tz::UTC).await {
        Ok(labels) => labels,
        Err(e) => {
            tracing::warn!(error = %e, "读取 Webhook 关联名称失败");
            Default::default()
        }
    };
    let ctx = TemplateCtx {
        payload: &c.payload,
        schema: schema.as_ref(),
        link_labels: Some(&labels),
    };
    let req = build_request(
        &c.method,
        &c.url,
        &c.headers,
        c.body_template.as_deref(),
        &ctx,
    );
    let outcome = send_once(client, &c, &req).await;
    webhooks::DeliveryResult {
        id: c.id,
        attempts: c.attempts,
        retries: c.retries,
        request: req,
        response_status: outcome.status.map(i32::from),
        response_body: outcome.body,
        error: outcome.error,
        ms: Some(started.elapsed().as_millis().min(i32::MAX as u128) as i32),
        outcome: classify(outcome.status),
    }
}

struct Sent {
    status: Option<u16>,
    body: Option<String>,
    error: Option<String>,
}

async fn send_once(client: &reqwest::Client, c: &webhooks::Claimed, req: &OutgoingRequest) -> Sent {
    use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

    let mut headers = HeaderMap::new();
    for (k, v) in &req.headers {
        // 存的时候校验过名字和值；这里再失败就跳过这一个头
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            headers.insert(name, value);
        }
    }
    let unix = Utc::now().timestamp();
    let event = c.op.map(|o| o.as_str()).unwrap_or("test");
    let mut put = |name: &'static str, value: String| {
        if let Ok(v) = HeaderValue::from_str(&value) {
            headers.insert(name, v);
        }
    };
    put("x-mt-webhook", c.webhook_id.to_string());
    put("x-mt-delivery", c.id.to_string());
    put("x-mt-event", event.to_string());
    put("x-mt-timestamp", unix.to_string());
    if let Some(secret) = &c.secret {
        put("x-mt-signature", sign(secret, unix, &req.body));
    }

    let method = reqwest::Method::from_bytes(c.method.as_bytes()).unwrap_or(reqwest::Method::POST);
    match client
        .request(method, &req.url)
        .headers(headers)
        .body(req.body.clone())
        .send()
        .await
    {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let bytes = resp.bytes().await.unwrap_or_default();
            Sent {
                status: Some(status),
                body: Some(String::from_utf8_lossy(&bytes).into_owned()),
                error: None,
            }
        }
        Err(e) => Sent {
            status: None,
            body: None,
            error: Some(describe(e)),
        },
    }
}

/// 把 reqwest 的错误写成人话，不带 URL（URL 里可能有凭据）。
pub(crate) fn describe(e: reqwest::Error) -> String {
    let e = e.without_url();
    if e.is_timeout() {
        format!("超时（{} 秒内没有响应）：{e}", DELIVER_TIMEOUT.as_secs())
    } else if e.is_connect() {
        format!("连不上目标：{e}")
    } else if e.is_request() {
        format!("请求没发出去：{e}")
    } else if e.is_body() || e.is_decode() {
        format!("读响应失败：{e}")
    } else {
        format!("{e}")
    }
}

/// 能被关停打断的等待。返回 true = 收到关停信号，调用方该收尾了。
pub(crate) async fn sleep(shutdown: &mut watch::Receiver<bool>, how_long: Duration) -> bool {
    if how_long.is_zero() {
        return *shutdown.borrow();
    }
    tokio::select! {
         // 值变成 true 和发送端被丢掉都算关停：前者是正常路径，后者是 main 已经走了
         changed = shutdown.changed() => changed.is_err() || *shutdown.borrow(),
        _ = tokio::time::sleep(how_long) => false,
    }
}

#[cfg(test)]
mod maintenance_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// 关停信号是「值变成 true」，不是「发送端被丢掉」：main 退出前一直攥着发送端等 worker，
    /// 所以只看 changed() 的 Err 会让循环永远收不到关停（2026-12-20 CI e2e 卡了 3 小时）。
    #[tokio::test]
    async fn sleep_wakes_up_when_the_value_flips_to_true() {
        let (tx, mut rx) = watch::channel(false);
        tx.send(true).unwrap();
        let woke = tokio::time::timeout(
            Duration::from_secs(2),
            sleep(&mut rx, Duration::from_secs(60)),
        )
        .await
        .expect("关停后 sleep 应当立刻返回，而不是睡满");
        assert!(woke);
    }

    #[tokio::test]
    async fn sleep_times_out_without_a_signal() {
        let (_tx, mut rx) = watch::channel(false);
        let woke = sleep(&mut rx, Duration::from_millis(20)).await;
        assert!(!woke);
    }

    #[tokio::test]
    async fn sleep_reports_a_dropped_sender() {
        let (tx, mut rx) = watch::channel(false);
        drop(tx);
        let woke = tokio::time::timeout(
            Duration::from_secs(2),
            sleep(&mut rx, Duration::from_secs(60)),
        )
        .await
        .expect("发送端丢了 sleep 应当立刻返回");
        assert!(woke);
    }
}
