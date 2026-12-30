//! 导入接口（合同 docs/API-M5.md §1）：POST /imports（multipart 上传）、POST /imports/{id}/commit、
//! GET /imports/{id}、DELETE /imports/{id}。
//!
//! 上传：读 multipart 里的 file + baseId，交给仓储层分析并建 analyzed 的任务行；文件超上限 → 413 IMPORT_TOO_LARGE。
//! 提交：合计不超过同步上限 → 200 且回做完了的任务；否则 202 回排队的任务，worker 跑。

use axum::{
    Json,
    extract::{
        DefaultBodyLimit, Multipart, State,
        multipart::{MultipartError, MultipartRejection},
    },
    http::StatusCode,
};
use bytes::Bytes;
use mt_core::error::{AppError, ErrorCode};
use mt_core::field::invalid;
use mt_core::import::{CommitRequest, MappingTo};
use mt_db::jobs::{self, Job, JobKind, JobStatus};
use std::collections::BTreeMap;
use uuid::Uuid;

use crate::{
    error::ApiError,
    extract::{Body as JsonBody, Id, Params},
    identity::Ident,
    scope,
    state::AppState,
};

/// multipart 本身出问题：太大 → 按导入的文件上限报；别的 → 415。
fn multipart_rejection(e: MultipartRejection, max_bytes: i64) -> ApiError {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        return ApiError(mt_core::import::too_large_bytes(max_bytes));
    }
    tracing::warn!(error = %e, "上传的 multipart 读不了");
    ApiError(AppError::new(
        ErrorCode::UnsupportedMediaType,
        "要用 multipart/form-data 上传，文件放在 file 字段",
    ))
}

fn multipart_error(e: MultipartError, max_bytes: i64) -> ApiError {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        return ApiError(mt_core::import::too_large_bytes(max_bytes));
    }
    ApiError(AppError::internal(format!("上传的文件读不完整：{e}")))
}

/// POST /imports：上传一个 CSV / TSV / XLSX，分析后回 analyzed 的任务（sheets 里每一列的建议类型）。
pub async fn upload(
    State(st): State<AppState>,
    Ident(ident): Ident,
    mp: Result<Multipart, MultipartRejection>,
) -> Result<(StatusCode, Json<Job>), ApiError> {
    let max = st.import_limits().max_bytes;
    let mut mp = mp.map_err(|e| multipart_rejection(e, max))?;
    let mut file_name: Option<String> = None;
    let mut delimiter = None;
    let mut bytes: Option<Bytes> = None;
    let mut base_id: Option<Uuid> = None;
    while let Some(field) = mp.next_field().await.map_err(|e| multipart_error(e, max))? {
        match field.name() {
            Some("file") => {
                file_name = field.file_name().map(str::to_string);
                bytes = Some(field.bytes().await.map_err(|e| multipart_error(e, max))?);
            }
            Some("delimiter") => {
                delimiter = Some(field.text().await.map_err(|e| multipart_error(e, max))?);
            }
            Some("baseId") => {
                let text = field.text().await.map_err(|e| multipart_error(e, max))?;
                base_id = Some(
                    Uuid::parse_str(text.trim()).map_err(|_| invalid("baseId", "不是合法的 id"))?,
                );
            }
            _ => {}
        }
    }
    let base_id = base_id.ok_or_else(|| invalid("baseId", "必填"))?;
    let file_name = file_name
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "import.csv".to_string());
    let bytes = bytes.ok_or_else(|| invalid("file", "没有文件"))?;
    let job = mt_db::imports::upload(
        &st.pools,
        st.storage().as_ref(),
        mt_db::imports::Upload {
            file_name: &file_name,
            delimiter: delimiter.as_deref(),
            bytes: &bytes,
            base_id,
            requested_by: ident.user_id,
        },
        &st.import_limits(),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(job)))
}

/// POST /imports/{id}/commit：同步的 200（status done、result 里有结果），异步的 202（status queued）。
pub async fn commit(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    JsonBody(req): JsonBody<CommitRequest>,
) -> Result<(StatusCode, Json<Job>), ApiError> {
    if req.new_linked_records
        || req.new_choices
        || req.targets.iter().any(|t| {
            t.table_id.is_none()
                || t.mapping
                    .iter()
                    .any(|m| matches!(m.to, Some(MappingTo::New(_))))
        })
    {
        let base = jobs::get(&st.pools.meta, id).await?.base()?;
        mt_db::permissions::require_full(
            &st.pools.meta,
            ident
                .effective_role()
                .unwrap_or(mt_core::role::Role::Viewer),
            Some(base),
        )
        .await?;
    }
    let scopes = {
        let mut scopes = BTreeMap::new();
        for target in &req.targets {
            let Some(table_id) = target.table_id else {
                continue;
            };
            let table = mt_db::tables::get(&st.pools.meta, table_id).await?;
            scopes.insert(table_id, scope::for_table(&st, &ident, table_id).await?);
            for mapping in &target.mapping {
                let Some(MappingTo::Field(reference)) = &mapping.to else {
                    continue;
                };
                if let Some((linked_table, _, _)) = table
                    .fields
                    .iter()
                    .find(|f| f.id == reference.field_id)
                    .and_then(|f| f.link_options())
                {
                    scopes.insert(
                        linked_table,
                        scope::for_table(&st, &ident, linked_table).await?,
                    );
                }
            }
        }
        for sc in scopes.values() {
            sc.check_import()?;
        }
        Some(scopes)
    };
    let c = mt_db::imports::commit(
        &st.pools,
        st.storage().as_ref(),
        id,
        ident.user_id,
        req,
        mt_db::imports::CommitContext {
            scopes,
            limits: &st.import_limits(),
            default_tz: st.default_tz(),
        },
    )
    .await?;
    let code = if c.sync {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    Ok((code, Json(c.job)))
}

/// GET /imports/{id}。
pub async fn get(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<Json<Job>, ApiError> {
    let mut job = jobs::get_of_kind(&st.pools.meta, id, JobKind::Import).await?;
    if job.requested_by.id != Some(ident.user_id)
        && !scope::for_base(&st, &ident, job.base()?).await?.is_all()
    {
        return Err(mt_db::error::not_found("任务").into());
    }
    mt_db::bases::get(&st.pools.meta, job.base()?).await?;
    if job.status == JobStatus::Analyzed {
        job.detail["syncRows"] = serde_json::json!(st.import_limits().sync_rows);
    }
    Ok(Json(job))
}

/// DELETE /imports/{id}：没提交 = 丢弃（删文件删行）；排队中 = 取消并删临时文件；进行中 = 请求停止
/// （执行方写完当前这一块就停，临时文件它删）；已结束 = 删临时文件，行留着。
pub async fn delete(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Params(params): Params,
) -> Result<StatusCode, ApiError> {
    let job = jobs::get_of_kind(&st.pools.meta, id, JobKind::Import).await?;
    if job.requested_by.id != Some(ident.user_id)
        && !scope::for_base(&st, &ident, job.base()?).await?.is_all()
    {
        return Err(mt_db::error::not_found("任务").into());
    }
    if params.get("onlyAnalyzed").is_some_and(|s| s == "true") && job.status != JobStatus::Analyzed
    {
        return Ok(StatusCode::NO_CONTENT);
    }
    match job.status {
        JobStatus::Analyzed => {
            mt_db::imports::discard(&st.pools, st.storage().as_ref(), id).await?
        }
        JobStatus::Queued => {
            jobs::cancel(&st.pools.meta, id).await?;
            mt_db::imports::delete_file(&st.pools, st.storage().as_ref(), id).await?;
        }
        JobStatus::Running => {
            jobs::cancel(&st.pools.meta, id).await?;
        }
        _ => mt_db::imports::delete_file(&st.pools, st.storage().as_ref(), id).await?,
    }
    Ok(StatusCode::NO_CONTENT)
}

/// 给路由层用的正文上限（上传那条路由单独套）。DefaultBodyLimit 在 router 里按配置算，这里只是让类型可见。
pub fn body_limit(max_bytes: i64) -> DefaultBodyLimit {
    DefaultBodyLimit::max(max_bytes.max(0) as usize + 1_048_576)
}
