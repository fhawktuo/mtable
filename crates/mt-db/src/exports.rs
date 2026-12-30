//! 导出任务（合同 docs/API-M5.md §2）：建任务 → 执行 → 收尾。
//!
//! 同步和异步走同一个 [run]：同步导出在请求里等它跑完，再把文件流回浏览器（任务行留着当日志）；
//! 异步导出由 worker 认领排队中的任务。执行时只看建任务那一刻存进任务行的 [ExportSpec]——
//! 筛选、排序、时区、列、请求人当时的可见范围——不回看现在的视图配置，跑到一半改视图不影响结果。
//! 文件按页写进文件存储（CSV 每页落一次盘；XLSX 常量内存模式边写边落临时文件），一百万行也不占内存。

use std::collections::{HashMap, HashSet};

use chrono::Utc;
use chrono_tz::Tz;
use mt_core::error::{AppError, ErrorCode};
use mt_core::events::{EventsQuery, MAX_EVENTS};
use mt_core::export::{
    Cell, EXPORT_PAGE_ROWS, ExportFormat, ExportLimits, ExportRequest, ExportSpec, Job, JobKind,
    JobProgress, JobStatus, SheetWriter, cell, human_size, lookup_target, sheet_name,
};
use mt_core::field::FieldDef;
use mt_core::history::ActorRef;
use mt_core::ics::{self, IcsSpec};
use mt_core::meta::ViewKind;
use mt_core::new_id;
use mt_core::notification::NotificationKind;
use mt_core::query::{FilterGroup, Maybe, RecordQuery, SortItem};
use mt_core::scope::Scope;
use mt_core::time::{self, parse_tz};
use serde_json::{Value, json};
use sqlx::postgres::PgPool;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

use crate::error::{db_error, not_found};
use crate::jobs::{self, NewJob, Outcome};
use crate::{links, records};
use crate::{tables, views};

/// 建导出任务要给的：参数在接口层就定死（哪些列、用什么筛选排序、按谁的可见范围）。
pub struct ExportOrder {
    pub base_id: Uuid,
    pub table_id: Uuid,
    pub view_id: Uuid,
    pub spec: ExportSpec,
    pub file_name: String,
    pub requested_by: ActorRef,
    /// 同步导出：建出来就是「进行中」，请求里等它跑完；worker 不会来认领。
    pub start_running: bool,
}

/// 结果文件在文件存储里的键。
pub fn storage_key(id: Uuid, format: ExportFormat) -> String {
    format!("exports/{id}.{}", format.ext())
}

/// 建一个导出任务。同一个视图同时进行的导出有上限（合同 §2.1：最多 2 个），超了 → JOB_IN_PROGRESS。
pub async fn create(
    meta: &PgPool,
    o: &ExportOrder,
    limits: &ExportLimits,
) -> Result<Job, AppError> {
    let id = new_id();
    let mut tx = meta.begin().await.map_err(db_error)?;
    jobs::lock_scope_tx(&mut tx, "export", o.view_id).await?;
    let running =
        jobs::count_in_progress_tx(&mut tx, JobKind::Export, o.base_id, Some(o.view_id)).await?;
    if running >= limits.max_per_view {
        return Err(AppError::new(
            ErrorCode::JobInProgress,
            format!(
                "这个视图已有 {running} 个导出在进行中，最多同时 {} 个",
                limits.max_per_view
            ),
        )
        .with_details(json!({ "running": running, "limit": limits.max_per_view })));
    }
    jobs::insert_tx(
        &mut tx,
        &NewJob {
            id,
            kind: JobKind::Export,
            base_id: Some(o.base_id),
            table_id: Some(o.table_id),
            view_id: Some(o.view_id),
            status: if o.start_running {
                JobStatus::Running
            } else {
                JobStatus::Queued
            },
            file_name: o.file_name.clone(),
            storage_key: Some(storage_key(id, o.spec.format)),
            size: None,
            request: serde_json::to_value(&o.spec)
                .map_err(|e| AppError::internal(format!("导出参数序列化失败：{e}")))?,
            expires_at: Some(Utc::now() + chrono::Duration::days(limits.file_days)),
            requested_by: o
                .requested_by
                .id
                .ok_or_else(|| AppError::internal("导出任务没有发起人"))?,
        },
    )
    .await?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::EXPORT, crate::audit::target::VIEW)
            .of(Some(o.view_id))
            .in_table(o.table_id)
            .named(o.file_name.clone())
            .after(serde_json::json!({ "fileName": o.file_name, "tableId": o.table_id, "viewId": o.view_id }))
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    let job = jobs::get_job(meta, id).await?;
    jobs::notify(meta, &job).await;
    Ok(job)
}

/// 跑完了：多少行、文件多大；日历导出里标题不可见或为空而跳过的条数（表格导出为 0）。
pub struct Ran {
    pub rows: i64,
    pub size: i64,
    pub skipped: i64,
}

/// 跑一个导出任务直到结束（或被取消）。
///
/// - row_cap：超过这么多行就停。同步导出传 sync_rows（调用方回 413 EXPORT_TOO_LARGE），异步传 max_rows（任务失败）。
/// - notify_done：跑完给发起人发 export_ready 通知（异步导出才发）。
///
/// 失败时文件删掉、任务行记下原因留着（任务行即日志），再把错误返回给调用方。
pub async fn run(
    pools: &crate::Pools,
    storage: &dyn mt_storage::Storage,
    job_id: Uuid,
    tz: Tz,
    row_cap: i64,
    notify_done: bool,
) -> Result<Ran, AppError> {
    let meta = &pools.meta;
    let row = jobs::get(meta, job_id).await?;
    if row.kind != JobKind::Export.as_str() {
        return Err(not_found("导出任务"));
    }
    if row.status == JobStatus::Queued.as_str() {
        if !jobs::mark_running(meta, job_id).await? {
            return Err(AppError::new(
                ErrorCode::ExportNotReady,
                "任务已被别的实例认领或已结束",
            ));
        }
    } else if row.status != JobStatus::Running.as_str() {
        return Err(AppError::new(ErrorCode::ExportNotReady, "任务已经结束"));
    }
    let key = row.storage_key.clone().filter(|k| !k.is_empty());
    let started = std::time::Instant::now();
    let spec: ExportSpec = serde_json::from_value(row.request.clone())
        .map_err(|e| AppError::internal(format!("导出参数读不出来：{e}")))?;
    match jobs::with_heartbeat(
        meta,
        job_id,
        run_inner(pools, storage, &row, &spec, tz, row_cap),
    )
    .await
    {
        Ok(ran) => {
            let mut result = json!({ "rows": ran.rows });
            if spec.format == ExportFormat::Ics {
                result["skipped"] = json!({ "noTitle": ran.skipped });
            }
            let done = jobs::try_finish(
                meta,
                job_id,
                &Outcome::Done {
                    result,
                    size: ran.size,
                },
            )
            .await?;
            if !done {
                if let Some(k) = &key {
                    let _ = storage.delete(k).await;
                }
                return Err(AppError::new(
                    ErrorCode::ExportNotReady,
                    "导出任务已结束或被取消",
                ));
            }
            tracing::info!(
                job = %job_id,
                rows = ran.rows,
                size = ran.size,
                ms = started.elapsed().as_millis() as u64,
                "导出完成"
            );
            if notify_done {
                notify_ready(meta, &row, &ran).await?;
            }
            Ok(ran)
        }
        Err(e) => {
            if let Some(k) = &key {
                let _ = storage.delete(k).await;
            }
            let _ = jobs::finish(
                meta,
                job_id,
                &Outcome::Failed {
                    error: e.message.clone(),
                },
            )
            .await;
            Err(e)
        }
    }
}

pub async fn verify_access(
    meta: &PgPool,
    row: &jobs::Row,
    user: Uuid,
    role: mt_core::role::Role,
) -> Result<(), AppError> {
    let spec: ExportSpec =
        serde_json::from_value(row.request.clone()).map_err(|_| not_found("导出任务"))?;
    if user != row.requested_by || role < spec.scope.role.unwrap_or(role) {
        return Err(AppError::new(ErrorCode::Forbidden, "请重新导出"));
    }
    verify_scopes(meta, row, &spec).await
}

async fn verify_scopes(meta: &PgPool, row: &jobs::Row, spec: &ExportSpec) -> Result<(), AppError> {
    spec.scope.check_export()?;
    if let Some(id) = row.view_id {
        let view = tables::get_view(meta, id).await?;
        if let Some(roles) = view.visible_roles
            && !spec
                .scope
                .role
                .is_some_and(|r| r >= mt_core::role::Role::Admin || roles.contains(&r))
        {
            return Err(not_found("视图"));
        }
    }
    crate::permissions::verify(
        meta,
        row.table_id.ok_or_else(|| not_found("表"))?,
        row.requested_by,
        &spec.scope,
    )
    .await?;
    for (table, scope) in &spec.linked_scopes {
        scope.check_export()?;
        crate::permissions::verify(meta, *table, row.requested_by, scope).await?;
    }
    Ok(())
}

async fn run_inner(
    pools: &crate::Pools,
    storage: &dyn mt_storage::Storage,
    row: &jobs::Row,
    spec: &ExportSpec,
    tz: Tz,
    row_cap: i64,
) -> Result<Ran, AppError> {
    let meta = &pools.meta;
    let table_id = row
        .table_id
        .ok_or_else(|| AppError::internal("导出任务没有表"))?;
    verify_scopes(meta, row, spec).await?;
    let schema = tables::load_schema(meta, table_id).await?;
    let spec_tz = parse_tz(Some(&spec.time_zone), tz)?;
    if let Some(ics) = &spec.ics {
        return run_ics(pools, storage, row, spec, ics, spec_tz, row_cap).await;
    }
    // 建任务之后被删掉的字段跳过；一个不剩就报错
    let fields: Vec<&FieldDef> = spec
        .columns
        .iter()
        .filter_map(|id| schema.get(*id))
        .collect();
    if fields.is_empty() {
        return Err(AppError::new(
            ErrorCode::ResourceNotFound,
            "要导出的字段都已删除",
        ));
    }
    let header: Vec<String> = fields.iter().map(|f| f.name.clone()).collect();
    let mut targets = HashMap::new();
    let mut lookups = HashMap::new();
    for field in &fields {
        let lookup = lookup_target(&schema, field);
        if let Some(target) = lookup {
            lookups.insert(field.id, target);
        }
        let target = field
            .link_options()
            .map(|(target, _, _)| target)
            .or_else(|| lookup.map(|(target, _)| target));
        if let Some(target) = target
            && spec.linked_scopes.contains_key(&target)
            && !targets.contains_key(&target)
        {
            targets.insert(target, tables::load_schema(meta, target).await?);
        }
    }
    let sheet = match spec.format {
        ExportFormat::Csv => String::new(),
        ExportFormat::Xlsx => sheet_name(&tables::get(meta, table_id).await?.name),
        // 日历导出在 run_ics 里分流，不会走到这里
        ExportFormat::Ics => String::new(),
    };
    let mut writer = SheetWriter::new(spec.format, &sheet, &header)?;
    let key = row
        .storage_key
        .as_deref()
        .filter(|k| !k.is_empty())
        .ok_or_else(|| AppError::internal("导出任务没有文件键"))?;
    let mut out = storage.create(key).await?;
    let mut size: i64 = 0;
    let mut rows: i64 = 0;
    let mut total: Option<i64> = None;
    let mut cursor: Option<String> = None;
    loop {
        if cursor.is_some() {
            verify_scopes(meta, row, spec).await?;
        }
        let q = RecordQuery {
            filter: Maybe::Set(spec.filter.clone()),
            sort: Maybe::Set(Some(spec.sort.clone())),
            limit: Some(EXPORT_PAGE_ROWS),
            cursor: cursor.clone(),
            time_zone: Some(spec.time_zone.clone()),
            group_by: Default::default(),
        };
        let page = records::search_in(
            &pools.data,
            &schema,
            &q,
            None,
            Vec::new(),
            spec_tz,
            &spec.scope,
        )
        .await?;
        if total.is_none() {
            total = page.total;
        }
        let mut labels = HashMap::new();
        for (target, target_schema) in &targets {
            let ids: HashSet<Uuid> = fields
                .iter()
                .filter(|f| f.link_options().is_some_and(|(id, _, _)| id == *target))
                .flat_map(|f| {
                    page.records
                        .iter()
                        .filter_map(move |r| r.data.get(f.id.to_string()).and_then(Value::as_array))
                        .flatten()
                })
                .filter_map(|v| v.as_str().and_then(|s| Uuid::parse_str(s).ok()))
                .collect();
            if ids.is_empty() {
                continue;
            }
            if let Some(scope) = spec.linked_scopes.get(target) {
                let found = links::record_labels(
                    &pools.data,
                    target_schema,
                    scope,
                    &ids.into_iter().collect::<Vec<_>>(),
                    spec_tz,
                )
                .await?;
                labels.insert(*target, found.into_iter().collect::<HashMap<_, _>>());
            }
        }
        let mut cells: Vec<Cell> = Vec::with_capacity(fields.len());
        for rec in &page.records {
            cells.clear();
            for f in &fields {
                let value = rec
                    .derived
                    .as_ref()
                    .and_then(|d| d.get(&f.id.to_string()))
                    .or_else(|| rec.data.get(f.id.to_string()))
                    .unwrap_or(&Value::Null);
                if let Some((target, _, _)) = f.link_options() {
                    let names = value
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().and_then(|s| Uuid::parse_str(s).ok()))
                        .filter_map(|id| labels.get(&target).and_then(|names| names.get(&id)))
                        .map(String::as_str)
                        .collect::<Vec<_>>();
                    cells.push(Cell::Text(crate::imports::link_names::encode(&names)));
                } else if let Some(&(target, target_field)) = lookups.get(&f.id) {
                    let target_field = spec
                        .linked_scopes
                        .get(&target)
                        .filter(|scope| {
                            !scope.hides(target_field)
                                && !scope.no_rows
                                && scope.row_filter.is_none()
                        })
                        .and_then(|_| targets.get(&target))
                        .and_then(|schema| schema.get(target_field));
                    let text = match (target_field, value.as_array()) {
                        (Some(field), Some(values)) => values
                            .iter()
                            .map(|v| cell(field, v).text())
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(", "),
                        _ => String::new(),
                    };
                    cells.push(Cell::Text(text));
                } else {
                    cells.push(cell(f, value));
                }
            }
            writer.line(&cells)?;
            rows += 1;
        }
        // CSV：这一页的字节落盘（XLSX 要到最后才有文件）
        let chunk = writer.take();
        if !chunk.is_empty() {
            size += chunk.len() as i64;
            out.write_all(&chunk)
                .await
                .map_err(mt_storage::storage_error)?;
        }
        // 被取消就停：文件删掉（任务行已经是 cancelled）
        if jobs::status(meta, row.id).await? != Some(JobStatus::Running) {
            drop(writer);
            drop(out);
            storage.delete(key).await?;
            return Err(AppError::new(ErrorCode::ExportNotReady, "任务已取消"));
        }
        if rows > row_cap {
            return Err(
                AppError::new(ErrorCode::ExportTooLarge, format!("结果超过 {row_cap} 行"))
                    .with_details(json!({ "rows": rows, "limit": row_cap })),
            );
        }
        // 进度写不进去不影响导出本身，记一笔就行
        if let Err(e) = jobs::set_progress(
            meta,
            row.id,
            row.base_id,
            JobKind::Export,
            JobProgress {
                processed: rows,
                total,
            },
        )
        .await
        {
            tracing::warn!(error = %e, job = %row.id, "导出进度写回失败");
        }
        match page.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    // XLSX 在此集中压缩，不能长时间占用心跳和其他任务的调度线程。
    if matches!(writer, SheetWriter::Xlsx(_)) {
        let bytes = tokio::task::spawn_blocking(move || writer.finish())
            .await
            .map_err(|e| AppError::internal(format!("XLSX 打包任务异常：{e}")))??;
        size += bytes.len() as i64;
        out.write_all(&bytes)
            .await
            .map_err(mt_storage::storage_error)?;
    }
    out.flush().await.map_err(mt_storage::storage_error)?;
    out.shutdown().await.map_err(mt_storage::storage_error)?;
    Ok(Ran {
        rows,
        size,
        skipped: 0,
    })
}

/// 日历导出（.ics，差距清单 X1）：按建任务时定下的区间与日历字段，把区间切成 ≤ 92 天的窗口逐个取事件
/// （[views::events_data_in]，与日历视图同一套日期映射、筛选与行 / 列权限），边取边写进文件存储。
///
/// - 跨窗口的事件按记录 ID 去重，只写一个 VEVENT（UID 稳定，重复导出不变）。
/// - 一个窗口的事件数超过 [MAX_EVENTS] → 明确报错（EXPORT_TOO_LARGE，details.reason = window），绝不静默截断。
/// - 标题不可见或为空的事件不写，计入 skipped（任务结果与 X-Export-Skipped 都报出来）；
///   开始值解析不出来的（取数层正常不会发生）同样按跳过计，不写没有 DTSTART 的坏事件。
/// - 空日历 → 合法的 0 个事件的 VCALENDAR。
async fn run_ics(
    pools: &crate::Pools,
    storage: &dyn mt_storage::Storage,
    row: &jobs::Row,
    spec: &ExportSpec,
    ics_spec: &IcsSpec,
    tz: Tz,
    row_cap: i64,
) -> Result<Ran, AppError> {
    let meta = &pools.meta;
    let table_id = row
        .table_id
        .ok_or_else(|| AppError::internal("导出任务没有表"))?;
    let view_id = row
        .view_id
        .ok_or_else(|| AppError::internal("导出任务没有视图"))?;
    let (from, to) = ics_spec.range()?;
    let mut view = tables::get_view(meta, view_id).await?;
    if view.kind != ViewKind::Calendar {
        // 和建任务时的校验同一个码（400 VALIDATION_FAILED，details.field = format）：视图还在，只是不再能这样导
        return Err(mt_core::field::invalid(
            "format",
            "视图已不是日历视图，无法导出 .ics",
        ));
    }
    // 用建任务那一刻的字段配置跑，不看视图后来的改动
    view.config.start_field_id = Some(ics_spec.start_field_id);
    view.config.end_field_id = ics_spec.end_field_id;
    view.config.display_field_id = ics_spec.display_field_id;
    view.config.title_field_ids = ics_spec.title_field_ids.clone();
    view.config.title_separator = ics_spec.title_separator.clone();
    view.config.daily_summaries = None;
    let schema = tables::load_schema(meta, table_id).await?;
    let key = row
        .storage_key
        .as_deref()
        .filter(|k| !k.is_empty())
        .ok_or_else(|| AppError::internal("导出任务没有文件键"))?;
    let mut out = storage.create(key).await?;
    let now = time::now_ms();
    let mut size = put(&mut out, ics::calendar_header(&view.name).as_bytes()).await?;
    let mut rows: i64 = 0;
    let mut skipped: i64 = 0;
    let mut seen: HashSet<Uuid> = HashSet::new();
    for (i, (w_from, w_to)) in ics::windows(from, to).into_iter().enumerate() {
        if i > 0 {
            verify_scopes(meta, row, spec).await?;
        }
        let q = EventsQuery {
            from: w_from.to_string(),
            to: w_to.to_string(),
            filter: Maybe::Set(spec.filter.clone()),
            limit: Some(MAX_EVENTS),
            time_zone: Some(spec.time_zone.clone()),
        };
        let page = views::events_data_in(&pools.data, &schema, &view, &q, tz, &spec.scope).await?;
        if page.truncated {
            return Err(AppError::new(
                ErrorCode::ExportTooLarge,
                format!(
                    "{w_from} 到 {w_to} 之间超过 {MAX_EVENTS} 个事件，请缩小区间或加筛选后再导出"
                ),
            )
            .with_details(
                json!({ "from": w_from, "to": w_to, "limit": MAX_EVENTS, "reason": "window" }),
            ));
        }
        for ev in &page.events {
            if !seen.insert(ev.record_id) {
                continue;
            }
            if ev.title.trim().is_empty() {
                skipped += 1;
                continue;
            }
            let Some(vevent) = ics::vevent(ev, tz, now) else {
                skipped += 1;
                continue;
            };
            size += put(&mut out, vevent.as_bytes()).await?;
            rows += 1;
        }
        // 被取消就停：文件删掉（任务行已经是 cancelled）
        if jobs::status(meta, row.id).await? != Some(JobStatus::Running) {
            drop(out);
            storage.delete(key).await?;
            return Err(AppError::new(ErrorCode::ExportNotReady, "任务已取消"));
        }
        if rows > row_cap {
            return Err(AppError::new(
                ErrorCode::ExportTooLarge,
                format!("结果超过 {row_cap} 个事件"),
            )
            .with_details(json!({ "rows": rows, "limit": row_cap })));
        }
        // 进度写不进去不影响导出本身，记一笔就行
        if let Err(e) = jobs::set_progress(
            meta,
            row.id,
            row.base_id,
            JobKind::Export,
            JobProgress {
                processed: rows + skipped,
                total: None,
            },
        )
        .await
        {
            tracing::warn!(error = %e, job = %row.id, "导出进度写回失败");
        }
    }
    size += put(&mut out, ics::CALENDAR_FOOTER.as_bytes()).await?;
    out.flush().await.map_err(mt_storage::storage_error)?;
    out.shutdown().await.map_err(mt_storage::storage_error)?;
    Ok(Ran {
        rows,
        size,
        skipped,
    })
}

/// 写一段字节，返回写了多少（计入文件大小）。
async fn put<W: AsyncWrite + Unpin>(out: &mut W, bytes: &[u8]) -> Result<i64, AppError> {
    out.write_all(bytes)
        .await
        .map_err(mt_storage::storage_error)?;
    Ok(bytes.len() as i64)
}

/// 导出完成的通知发给发起人：标题「导出完成：<文件名>」，正文「1234 行 · 186 KB」，
/// 点开落到 Base 设置的「导入导出」页签（baseId 有，tableId / recordId 为空）。
async fn notify_ready(meta: &PgPool, row: &jobs::Row, ran: &Ran) -> Result<(), AppError> {
    crate::notifications::insert_many(
        meta,
        &[crate::notifications::NewNotification {
            user_id: row.requested_by,
            base_id: row.base()?,
            automation_id: None,
            run_id: None,
            title: format!("导出完成：{}", row.file_name),
            body: Some(if row.request["format"] == "ics" {
                format!(
                    "{} 个事件 · {}{}",
                    ran.rows,
                    human_size(ran.size),
                    if ran.skipped > 0 {
                        format!("，跳过 {} 条（标题不可见或为空）", ran.skipped)
                    } else {
                        String::new()
                    }
                )
            } else {
                format!("{} 行 · {}", ran.rows, human_size(ran.size))
            }),
            table_id: None,
            record_id: None,
            kind: NotificationKind::ExportReady,
            actor_id: None,
            comment_id: None,
        }],
    )
    .await?;
    Ok(())
}

/// 删掉任务行和它的文件（同步导出超限时用：这个任务不算发生过）。
pub async fn discard(
    meta: &PgPool,
    storage: &dyn mt_storage::Storage,
    id: Uuid,
) -> Result<(), AppError> {
    if let Ok(row) = jobs::get(meta, id).await
        && let Some(k) = row.storage_key.filter(|k| !k.is_empty())
    {
        let _ = storage.delete(&k).await;
    }
    jobs::delete(meta, id).await?;
    Ok(())
}

/// 删掉一个已完成任务的文件（行留着，file_deleted_at 记下时间）。
pub async fn delete_file(
    meta: &PgPool,
    storage: &dyn mt_storage::Storage,
    id: Uuid,
) -> Result<bool, AppError> {
    let row = jobs::get(meta, id).await?;
    if row.file_deleted_at.is_some() || row.storage_key.as_deref().unwrap_or("").is_empty() {
        return Ok(false);
    }
    let key = row.storage_key.unwrap_or_default();
    storage.delete(&key).await?;
    jobs::set_file_deleted(meta, id).await?;
    Ok(true)
}

/// 建任务那一刻定下来的参数：请求里没传的用视图保存的，传了以请求为准；
/// 列 = 视图可见的或全部字段（都只含请求人看得见的）。时区不合法 → VALIDATION_FAILED。
pub fn resolve_spec(
    req: &ExportRequest,
    view_filter: Option<FilterGroup>,
    view_sort: Vec<SortItem>,
    columns: Vec<Uuid>,
    scope: Scope,
    default_tz: Tz,
    ics: Option<IcsSpec>,
) -> Result<(ExportSpec, Tz), AppError> {
    let time_zone = match req.time_zone.as_deref().filter(|s| !s.is_empty()) {
        None => default_tz.name().to_string(),
        Some(name) => match name.parse::<Tz>() {
            Ok(_) => name.to_string(),
            Err(_) => {
                return Err(mt_core::field::invalid(
                    "timeZone",
                    "不是合法的 IANA 时区名",
                ));
            }
        },
    };
    let tz: Tz = time_zone.parse().unwrap_or(default_tz);
    let spec = ExportSpec {
        format: req.format,
        fields: req.fields,
        filter: match &req.filter {
            Maybe::Skip => view_filter,
            Maybe::Set(f) => f.clone(),
        },
        sort: match &req.sort {
            Maybe::Skip => view_sort,
            Maybe::Set(s) => s.clone().unwrap_or_default(),
        },
        time_zone,
        columns,
        scope,
        linked_scopes: Default::default(),
        ics,
    };
    Ok((spec, tz))
}
