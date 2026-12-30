//! LLM 调用记录的查询接口（admin 组，方案 docs/LLM调用数据与日志方案.md §3.6）：
//! 列表（核对页 / 模型调用页）、按任务统计、NDJSON 导出（训练脚本拿数据）。
use crate::{error::ApiError, state::AppState};
use axum::{
    Json,
    body::Body,
    extract::{Query, State},
    http::{StatusCode, header},
    response::Response,
};
use bytes::{Bytes, BytesMut};
use mt_core::{AppError, ErrorCode};
use mt_db::llm_calls::{self, Call, Filter, Origin, Status};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::convert::Infallible;
use uuid::Uuid;

fn invalid(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ValidationFailed, message)
}

/// 列表与统计的查询参数（camelCase，与其它接口一致）。
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListQuery {
    run_id: Option<Uuid>,
    base_id: Option<Uuid>,
    task_key: Option<String>,
    origin: Option<String>,
    connection_id: Option<Uuid>,
    status: Option<String>,
    overridden: Option<bool>,
    from: Option<chrono::DateTime<chrono::Utc>>,
    to: Option<chrono::DateTime<chrono::Utc>>,
    cursor: Option<Uuid>,
    limit: Option<i64>,
}

/// 导出的查询参数：跨运行按任务 / 连接 / 时间筛，也可只导某次运行；cursor 翻页。
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportQuery {
    run_id: Option<Uuid>,
    base_id: Option<Uuid>,
    task_key: Option<String>,
    origin: Option<String>,
    connection_id: Option<Uuid>,
    status: Option<String>,
    from: Option<chrono::DateTime<chrono::Utc>>,
    to: Option<chrono::DateTime<chrono::Utc>>,
    cursor: Option<Uuid>,
    limit: Option<i64>,
    overridden: Option<bool>,
}

fn parse_origin(s: &Option<String>) -> Result<Option<Origin>, AppError> {
    match s.as_deref() {
        None => Ok(None),
        Some("import_plan") => Ok(Some(Origin::ImportPlan)),
        Some("automation") => Ok(Some(Origin::Automation)),
        Some("automation_retry") => Ok(Some(Origin::AutomationRetry)),
        Some("connection_test") => Ok(Some(Origin::ConnectionTest)),
        Some(other) => Err(invalid(format!("origin 不合法：{other}"))),
    }
}

fn parse_status(s: &Option<String>) -> Result<Option<Status>, AppError> {
    match s.as_deref() {
        None => Ok(None),
        Some("success") => Ok(Some(Status::Success)),
        Some("invalid") => Ok(Some(Status::Invalid)),
        Some("http_error") => Ok(Some(Status::HttpError)),
        Some("network_error") => Ok(Some(Status::NetworkError)),
        Some(other) => Err(invalid(format!("status 不合法：{other}"))),
    }
}

fn parse_limit(raw: Option<i64>, default: i64, max: i64, what: &str) -> Result<i64, AppError> {
    match raw {
        None => Ok(default),
        Some(n) if (1..=max).contains(&n) => Ok(n),
        Some(n) => Err(invalid(format!(
            "{what}必须是 1–{max} 的整数（现在是 {n}）"
        ))),
    }
}

/// 对外的形状：字段名 camelCase，时间 ISO 8601。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CallView {
    id: Uuid,
    created_at: String,
    origin: String,
    run_id: Option<Uuid>,
    row_number: Option<i64>,
    step_id: Option<String>,
    step_name: Option<String>,
    output_column: String,
    attempt: i16,
    base_id: Option<Uuid>,
    actor_id: Option<Uuid>,
    connection_id: Uuid,
    model: String,
    endpoint_host: String,
    response_model: Option<String>,
    response_id: Option<String>,
    input: Value,
    instructions: String,
    candidates: Value,
    prompt_variant: String,
    prompt_version: i16,
    task_key: String,
    status: String,
    http_status: Option<i32>,
    raw_content: Option<String>,
    category: Option<String>,
    category_path: Option<Value>,
    error_code: Option<String>,
    error: Option<String>,
    latency_ms: i32,
    prompt_tokens: Option<i32>,
    completion_tokens: Option<i32>,
    overridden: bool,
    final_value: Option<String>,
}

fn view(c: &Call) -> CallView {
    CallView {
        id: c.id,
        created_at: c
            .created_at
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        origin: c.origin.clone(),
        run_id: c.run_id,
        row_number: c.row_number,
        step_id: c.step_id.clone(),
        step_name: c.step_name.clone(),
        output_column: c.output_column.clone(),
        attempt: c.attempt,
        base_id: c.base_id,
        actor_id: c.actor_id,
        connection_id: c.connection_id,
        model: c.model.clone(),
        endpoint_host: c.endpoint_host.clone(),
        response_model: c.response_model.clone(),
        response_id: c.response_id.clone(),
        input: c.input.clone(),
        instructions: c.instructions.clone(),
        candidates: c.candidates.clone(),
        prompt_variant: c.prompt_variant.clone(),
        prompt_version: c.prompt_version,
        task_key: c.task_key.clone(),
        status: c.status.clone(),
        http_status: c.http_status,
        raw_content: c.raw_content.clone(),
        category: c.category.clone(),
        category_path: c.category_path.clone(),
        error_code: c.error_code.clone(),
        error: c.error.clone(),
        latency_ms: c.latency_ms,
        prompt_tokens: c.prompt_tokens,
        completion_tokens: c.completion_tokens,
        overridden: c.overridden,
        final_value: c.final_value.clone(),
    }
}

/// GET /llm-calls：一次运行或按筛选的调用列表，cursor 翻页（50 一页，最多 200）。
pub async fn list(
    State(st): State<AppState>,
    Query(q): Query<ListQuery>,
) -> Result<Json<Value>, ApiError> {
    let filter = Filter {
        run_id: q.run_id,
        task_key: q.task_key,
        origin: parse_origin(&q.origin)?,
        connection_id: q.connection_id,
        status: parse_status(&q.status)?,
        overridden: q.overridden,
        base_id: q.base_id,
        from: q.from,
        to: q.to,
    };
    let limit = parse_limit(q.limit, 50, 200, "limit")?;
    let rows = llm_calls::page(&st.pools.meta, &filter, q.cursor, limit).await?;
    let next = if rows.len() as i64 == limit {
        rows.last().map(|r| r.id)
    } else {
        None
    };
    Ok(Json(
        json!({ "items": rows.iter().map(view).collect::<Vec<_>>(), "next": next }),
    ))
}

/// GET /llm-calls/stats：按任务（task_key）汇总 + 总计。
pub async fn stats(
    State(st): State<AppState>,
    Query(q): Query<ListQuery>,
) -> Result<Json<Value>, ApiError> {
    let filter = Filter {
        run_id: q.run_id,
        task_key: q.task_key,
        origin: parse_origin(&q.origin)?,
        connection_id: q.connection_id,
        status: parse_status(&q.status)?,
        overridden: q.overridden,
        base_id: q.base_id,
        from: q.from,
        to: q.to,
    };
    let (tasks, total) = llm_calls::stats(&st.pools.meta, &filter).await?;
    Ok(Json(json!({
        "tasks": tasks,
        "total": {
            "calls": total.calls,
            "success": total.success,
            "successRate": total.success_rate(),
            "p50Ms": total.p50_ms,
            "p95Ms": total.p95_ms,
            "promptTokens": total.prompt_tokens,
            "completionTokens": total.completion_tokens,
            "overridden": total.overridden,
            "overriddenRate": total.overridden_rate(),
        }
    })))
}

/// 导出一行的形状（方案 §3.6）：一个样本一行。candidates 给末级名，训练脚本不用再展开路径。
fn export_row(c: &Call) -> Value {
    let candidates: Vec<&str> = c
        .candidates
        .as_array()
        .map(|a| a.iter().filter_map(|x| x["name"].as_str()).collect())
        .unwrap_or_default();
    json!({
        "id": c.id,
        "createdAt": c.created_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "taskKey": c.task_key,
        "origin": c.origin,
        "status": c.status,
        "input": c.input,
        "instructions": c.instructions,
        "candidates": candidates,
        "label": c.category,
        "labelPath": c.category_path,
        "model": c.model,
        "promptTokens": c.prompt_tokens,
        "completionTokens": c.completion_tokens,
        "latencyMs": c.latency_ms,
        "overridden": c.overridden,
        "finalValue": c.final_value,
    })
}

/// 每次从库里取多少行（导出按 1000 行一批翻页，边取边写）。
const EXPORT_BATCH: i64 = 1000;
/// 导出单次上限（方案 §3.6）。
const EXPORT_MAX: i64 = 100_000;

/// GET /llm-calls/export：流式 NDJSON，一行一个样本。默认只导 status=success；
/// 达到上限时停下，调用方拿最后一行的 id 当 cursor 接着导。
pub async fn export(
    State(st): State<AppState>,
    Query(q): Query<ExportQuery>,
) -> Result<Response, ApiError> {
    let filter = Filter {
        run_id: q.run_id,
        task_key: q.task_key,
        origin: parse_origin(&q.origin)?,
        connection_id: q.connection_id,
        status: parse_status(&q.status)?.or(Some(Status::Success)),
        overridden: q.overridden,
        base_id: q.base_id,
        from: q.from,
        to: q.to,
    };
    let limit = parse_limit(q.limit, 50_000, EXPORT_MAX, "limit")?;
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(4);
    let pool = st.pools.meta.clone();
    tokio::spawn(async move {
        let mut after = q.cursor;
        let mut sent: i64 = 0;
        let mut buf = BytesMut::with_capacity(EXPORT_BATCH as usize * 512);
        while sent < limit {
            let want = (limit - sent).min(EXPORT_BATCH);
            let rows = match llm_calls::page(&pool, &filter, after, want).await {
                Ok(rows) => rows,
                Err(e) => {
                    tracing::error!(error = %e, "LLM 调用记录导出中断");
                    break;
                }
            };
            if rows.is_empty() {
                break;
            }
            buf.clear();
            for row in &rows {
                if let Ok(line) = serde_json::to_vec(&export_row(row)) {
                    buf.extend_from_slice(&line);
                    buf.extend_from_slice(b"\n");
                }
            }
            after = rows.last().map(|r| r.id);
            sent += rows.len() as i64;
            if tx.send(Ok(buf.split().freeze())).await.is_err() {
                return;
            }
            if (rows.len() as i64) < want {
                break;
            }
        }
    });
    let mut res = Response::new(Body::from_stream(
        tokio_stream::wrappers::ReceiverStream::new(rx),
    ));
    *res.status_mut() = StatusCode::OK;
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/x-ndjson; charset=utf-8"),
    );
    res.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        header::HeaderValue::from_static("attachment; filename=\"llm-calls.ndjson\""),
    );
    res.headers_mut()
        .insert("x-export-limit", header::HeaderValue::from(limit));
    Ok(res)
}
