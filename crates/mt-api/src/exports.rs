//! 导出（合同 docs/API-M5.md §2）：POST /views/{id}/export、GET /exports/{id}、GET /exports/{id}/file、
//! DELETE /exports/{id}、GET /bases/{id}/jobs。
//!
//! 同步导出（CSV / 日历 .ics、没要 async）：请求里等任务跑完，文件直接流回浏览器（X-Export-Rows 报行数；
//! .ics 跳过了标题不可见的事件时再带 X-Export-Skipped），
//! 任务行留着当日志。超过同步上限 → 413 EXPORT_TOO_LARGE，这个任务连行带文件删掉（前端自动改异步再发）。
//! 异步导出（XLSX 一律异步）：202 回任务，worker 认领后跑，完了给发起人发 export_ready 通知。
//! 导哪些列、按什么筛选排序、请求人看得见什么，都在建任务那一刻定死存进任务行（合同 §2.1）。
//! 日历 .ics（差距清单 X1，合同 API-M5 §2.3）：只接受日历视图，from / to 必填，复用事件查询的
//! 日期映射与行 / 列权限；区间超过 92 天按窗口取、按记录去重；超过单窗上限报错不截断。

use std::collections::HashMap;

use axum::{
    Json,
    body::Body,
    extract::State,
    http::{Response, StatusCode, header},
    response::{IntoResponse, Response as AxumResponse},
};
use mt_core::error::{AppError, ErrorCode};
use mt_core::export::{
    ExportFormat, ExportRequest, Job, content_disposition, export_columns, export_file_name,
};
use mt_core::field::invalid;
use mt_core::history::parse_limit;
use mt_core::history::{ActorKind, ActorRef};
use mt_core::ics::IcsSpec;
use mt_db::exports::{self, ExportOrder};
use mt_db::jobs::{self, JobKind, JobStatus};
use serde::Serialize;

use crate::{
    error::ApiError,
    extract::{Body as JsonBody, Id, Params},
    identity::Ident,
    scope,
    state::AppState,
};

/// 任务列表一页默认多少条
const DEFAULT_LIMIT: u64 = 50;
/// 任务列表一页最多多少条
const MAX_LIMIT: u64 = 200;

/// 建导出任务。同步的回文件流，异步的 202 回任务。
pub async fn create(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(view_id): Id,
    JsonBody(req): JsonBody<ExportRequest>,
) -> Result<AxumResponse, ApiError> {
    let view = mt_db::tables::get_view(&st.pools.meta, view_id).await?;
    crate::views::require_visible(&view, &ident)?;
    let schema = mt_db::tables::load_schema(&st.pools.meta, view.table_id).await?;
    let table = mt_db::tables::get(&st.pools.meta, view.table_id).await?;
    let sc = scope::for_table(&st, &ident, view.table_id).await?;
    sc.check_export()?;
    // .ics：只有日历视图、区间必填、开始字段与至少一个标题字段要在请求人的可见范围内
    let ics = if req.format == ExportFormat::Ics {
        let spec = IcsSpec::from_request(&req, &view)?;
        spec.check_visible(&sc, &schema)?;
        Some(spec)
    } else {
        None
    };
    let columns = if ics.is_some() {
        Vec::new()
    } else {
        export_columns(&schema, &view, req.fields, &sc)
    };
    if ics.is_none() && columns.is_empty() {
        return Err(ApiError(invalid("fields", "没有可导出的列")));
    }
    let (mut spec, tz) = exports::resolve_spec(
        &req,
        view.config.filter.clone(),
        view.config.sort.clone(),
        columns,
        sc,
        st.default_tz(),
        ics,
    )?;
    let visible = spec.scope.visible_schema(&schema);
    if let Some(group) = spec.scope.resolved_filter(&visible, spec.filter.as_ref())? {
        use mt_core::query::{QueryCtx, SelectSql, compile_filter};
        compile_filter(
            &visible,
            &group,
            &QueryCtx {
                tz,
                now: mt_core::time::now_ms(),
            },
            &mut SelectSql::default(),
            &mut String::new(),
        )?;
    }
    for field in schema
        .fields
        .iter()
        .filter(|f| spec.columns.contains(&f.id))
    {
        let target = field
            .link_options()
            .map(|(target, _, _)| target)
            .or_else(|| mt_core::export::lookup_target(&schema, field).map(|(target, _)| target));
        if let Some(target) = target
            && !spec.linked_scopes.contains_key(&target)
        {
            let linked = scope::for_table(&st, &ident, target).await?;
            linked.check_export()?;
            spec.linked_scopes.insert(target, linked);
        }
    }
    // XLSX 只能异步：要等整个文件写完才能给；传了 async: false 也回 202。CSV 与 .ics 默认同步。
    let sync = !req.run_async && matches!(spec.format, ExportFormat::Csv | ExportFormat::Ics);
    let file_name = export_file_name(&table.name, &view.name, chrono::Utc::now(), tz, spec.format);
    let job = exports::create(
        &st.pools.meta,
        &ExportOrder {
            base_id: table.base_id,
            table_id: view.table_id,
            view_id,
            spec,
            file_name,
            requested_by: ActorRef {
                id: Some(ident.user_id),
                kind: ActorKind::User,
                name: Some(ident.name.clone()),
            },
            start_running: sync,
        },
        &st.export_limits(),
    )
    .await?;
    if !sync {
        return Ok((StatusCode::ACCEPTED, Json(job)).into_response());
    }
    if let Err(e) = exports::run(
        &st.pools,
        st.storage().as_ref(),
        job.id,
        st.default_tz(),
        st.export_limits().sync_rows,
        false,
    )
    .await
    {
        if e.code == ErrorCode::ExportTooLarge {
            // 同步超限：这个任务不算发生过（行和文件都删），前端会自动改异步再发
            let _ = exports::discard(&st.pools.meta, st.storage().as_ref(), job.id).await;
        }
        return Err(ApiError(e));
    }
    let row = jobs::get(&st.pools.meta, job.id).await?;
    exports::verify_access(
        &st.pools.meta,
        &row,
        ident.user_id,
        ident
            .effective_role()
            .unwrap_or(mt_core::role::Role::Viewer),
    )
    .await?;
    stream_file(&st, &row).await
}

/// 一个导出任务（viewer）。Base 在回收站 → 404。
pub async fn get(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<Json<Job>, ApiError> {
    let job = jobs::get_of_kind(&st.pools.meta, id, JobKind::Export).await?;
    ensure_job_view_visible(&st, &ident, job.view_id).await?;
    if job.requested_by.id != Some(ident.user_id)
        && !scope::for_base(&st, &ident, job.base()?).await?.is_all()
    {
        return Err(mt_db::error::not_found("任务").into());
    }
    mt_db::bases::get(&st.pools.meta, job.base()?).await?;
    Ok(Json(job))
}

/// 下结果文件：done 才行，否则 409 EXPORT_NOT_READY；文件过期删了也是 409。
pub async fn file(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<AxumResponse, ApiError> {
    let job = jobs::get_of_kind(&st.pools.meta, id, JobKind::Export).await?;
    ensure_job_view_visible(&st, &ident, job.view_id).await?;
    if job.requested_by.id != Some(ident.user_id)
        && !scope::for_base(&st, &ident, job.base()?).await?.is_all()
    {
        return Err(mt_db::error::not_found("任务").into());
    }
    mt_db::bases::get(&st.pools.meta, job.base()?).await?;
    if job.status != JobStatus::Done {
        return Err(ApiError(
            AppError::new(ErrorCode::ExportNotReady, "导出还没完成")
                .with_details(serde_json::json!({ "status": job.status.as_str() })),
        ));
    }
    let row = jobs::get(&st.pools.meta, id).await?;
    if row.file_deleted_at.is_some() {
        return Err(ApiError(AppError::new(
            ErrorCode::ExportNotReady,
            "文件已过期删除，请重新导出",
        )));
    }
    exports::verify_access(
        &st.pools.meta,
        &row,
        ident.user_id,
        ident
            .effective_role()
            .unwrap_or(mt_core::role::Role::Viewer),
    )
    .await?;
    stream_file(&st, &row).await
}

/// 从文件存储按流读回去：Content-Type / Content-Disposition / X-Export-Rows（合同 §2.2）；
/// .ics 跳过了标题不可见的事件时带 X-Export-Skipped（合同 §2.3）。
async fn stream_file(st: &AppState, row: &jobs::Row) -> Result<AxumResponse, ApiError> {
    let format = ExportFormat::parse(row.request["format"].as_str().unwrap_or("csv"))
        .unwrap_or(ExportFormat::Csv);
    let key = row
        .storage_key
        .as_deref()
        .filter(|k| !k.is_empty())
        .ok_or_else(|| AppError::new(ErrorCode::ExportNotReady, "这个任务没有文件"))?;
    let reader = st
        .storage()
        .open(key)
        .await?
        .ok_or_else(|| AppError::new(ErrorCode::ExportNotReady, "文件不在了，请重新导出"))?;
    let rows = row
        .result
        .as_ref()
        .and_then(|r| r.get("rows"))
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);
    let skipped = row
        .result
        .as_ref()
        .and_then(|r| r.get("skipped"))
        .and_then(|s| s.get("noTitle"))
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);
    let mut res = Response::new(Body::from_stream(tokio_util::io::ReaderStream::new(reader)));
    *res.status_mut() = StatusCode::OK;
    let h = res.headers_mut();
    h.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, no-store"),
    );
    h.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_str(format.media_type()).expect("静态媒体类型"),
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        header::HeaderValue::from_str(&content_disposition(&row.file_name))
            .expect("Content-Disposition 只含 ASCII"),
    );
    h.insert(
        "x-export-rows",
        header::HeaderValue::from_str(&rows.to_string()).expect("数字"),
    );
    h.insert(
        "x-export-job",
        header::HeaderValue::from_str(&row.id.to_string()).expect("UUID"),
    );
    if skipped > 0 {
        h.insert(
            "x-export-skipped",
            header::HeaderValue::from_str(&skipped.to_string()).expect("数字"),
        );
    }
    Ok(res)
}

/// 取消或删文件：排队 / 进行中 → 取消（跑着的下一页就停）；done → 删结果文件（行留着）。
/// 已经结束、文件已经删了：也 204。
pub async fn delete(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let job = jobs::get_of_kind(&st.pools.meta, id, JobKind::Export).await?;
    if job.requested_by.id != Some(ident.user_id)
        && !scope::for_base(&st, &ident, job.base()?).await?.is_all()
    {
        return Err(mt_db::error::not_found("任务").into());
    }
    ensure_job_view_visible(&st, &ident, job.view_id).await?;
    match job.status {
        JobStatus::Queued | JobStatus::Running => {
            jobs::cancel(&st.pools.meta, id).await?;
        }
        JobStatus::Done => {
            exports::delete_file(&st.pools.meta, st.storage().as_ref(), id).await?;
        }
        _ => {}
    }
    Ok(StatusCode::NO_CONTENT)
}

/// 某个 Base 的任务（导入 + 导出），新的在前（合同 §1.5：Base 设置的「导入导出」页签用）。
#[derive(Serialize)]
pub struct JobList {
    pub items: Vec<Job>,
}

pub async fn jobs(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(base_id): Id,
    Params(p): Params,
) -> Result<Json<JobList>, ApiError> {
    reject_unknown(&p)?;
    let limit = parse_limit(
        p.get("limit").map(String::as_str),
        DEFAULT_LIMIT,
        MAX_LIMIT,
        "limit",
    )? as i64;
    mt_db::bases::get(&st.pools.meta, base_id).await?;
    let items = jobs::list_by_base(&st.pools.meta, base_id, limit).await?;
    let mut visible = Vec::with_capacity(items.len());
    for job in items {
        let allowed = match job.view_id {
            None => true,
            Some(view_id) => async_view_visible(&st, &ident, view_id).await,
        };
        if allowed {
            visible.push(job);
        }
    }
    let mut items = visible;
    if !scope::for_base(&st, &ident, base_id).await?.is_all() {
        items.retain(|j| j.requested_by.id == Some(ident.user_id));
    }
    Ok(Json(JobList { items }))
}

async fn async_view_visible(
    st: &AppState,
    ident: &crate::identity::Identity,
    view_id: uuid::Uuid,
) -> bool {
    match mt_db::tables::get_view(&st.pools.meta, view_id).await {
        Ok(view) => crate::views::can_see(&view, ident),
        Err(_) => false,
    }
}

async fn ensure_job_view_visible(
    st: &AppState,
    ident: &crate::identity::Identity,
    view_id: Option<uuid::Uuid>,
) -> Result<(), ApiError> {
    if let Some(view_id) = view_id {
        let view = mt_db::tables::get_view(&st.pools.meta, view_id).await?;
        crate::views::require_visible(&view, ident)?;
    }
    Ok(())
}

fn reject_unknown(p: &HashMap<String, String>) -> Result<(), ApiError> {
    match p.keys().find(|k| k.as_str() != "limit") {
        Some(k) => Err(ApiError(invalid(k, "不认识的查询参数"))),
        None => Ok(()),
    }
}
