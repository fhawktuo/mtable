//! LLM 分类调用记录（方案 docs/LLM调用数据与日志方案.md §3）：每一次真正发到模型的调用一行。
//!
//! 一个表三个用途：训练小分类器的数据池（按 task_key 分任务，overridden / final_value 给纠正标签）、
//! 用户在界面里看的业务日志（L2）、按自己的保留期清理（与自动化 / 导入运行日志的保留期无关）。
//! 只记真正发出去的调用：发请求前被拦下的配置错误不进表，走 warn 日志。
//! 不存密钥，不存整段 HTTP 响应体；`raw_content` 只留回复原话的前 4 KB。

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use mt_core::error::AppError;
use mt_core::ids::new_id;

use crate::db_error;

/// 默认保留天数；0 = 永不清理（mt-worker 读 MT_LLM_CALL_RETENTION_DAYS）。
pub const DEFAULT_RETENTION_DAYS: i64 = 730;
/// `raw_content` 最多留多少字符（按字符不按字节，中文一列类别名一般几十字节）。
pub const RAW_CONTENT_MAX_CHARS: usize = 4096;

/// 来路。连接测试不算业务，单独一类方便筛掉。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    ImportPlan,
    Automation,
    AutomationRetry,
    ConnectionTest,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::ImportPlan => "import_plan",
            Origin::Automation => "automation",
            Origin::AutomationRetry => "automation_retry",
            Origin::ConnectionTest => "connection_test",
        }
    }
}

/// 四种结果：`Success` 解析成功且在候选内；`Invalid` 模型回了但用不了（空、JSON 坏、类别不在候选内）；
/// `HttpError` 非 2xx；`NetworkError` 连接 / 超时 / 读流失败。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Success,
    Invalid,
    HttpError,
    NetworkError,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Success => "success",
            Status::Invalid => "invalid",
            Status::HttpError => "http_error",
            Status::NetworkError => "network_error",
        }
    }
}

/// `raw_content` 截断：超过上限就留前 `RAW_CONTENT_MAX_CHARS` 个字符。
pub fn truncate_raw(content: &str) -> String {
    if content.chars().count() <= RAW_CONTENT_MAX_CHARS {
        content.to_string()
    } else {
        content.chars().take(RAW_CONTENT_MAX_CHARS).collect()
    }
}

/// 一次调用要落库的全部字段，由调用方在出口处组好（方案 §3.4）。
#[derive(Debug, Clone)]
pub struct NewCall {
    pub origin: Origin,
    pub run_id: Option<Uuid>,
    pub row_number: Option<i64>,
    pub step_id: Option<String>,
    pub step_name: Option<String>,
    pub output_column: String,
    pub attempt: i16,
    pub base_id: Option<Uuid>,
    pub actor_id: Option<Uuid>,
    pub connection_id: Uuid,
    pub model: String,
    pub endpoint_host: String,
    pub response_model: Option<String>,
    pub response_id: Option<String>,
    pub input: Value,
    pub instructions: String,
    pub candidates: Value,
    /// "plain" | "numbered"
    pub prompt_variant: &'static str,
    pub prompt_version: i16,
    pub task_key: String,
    pub status: Status,
    pub http_status: Option<i32>,
    pub raw_content: Option<String>,
    pub category: Option<String>,
    pub category_path: Option<Value>,
    pub error_code: Option<String>,
    pub error: Option<String>,
    pub latency_ms: i32,
    pub prompt_tokens: Option<i32>,
    pub completion_tokens: Option<i32>,
}

/// 读出来的一行。
#[derive(Debug, Clone)]
pub struct Call {
    pub id: Uuid,
    pub created_at: DateTime<Utc>,
    pub origin: String,
    pub run_id: Option<Uuid>,
    pub row_number: Option<i64>,
    pub step_id: Option<String>,
    pub step_name: Option<String>,
    pub output_column: String,
    pub attempt: i16,
    pub base_id: Option<Uuid>,
    pub actor_id: Option<Uuid>,
    pub connection_id: Uuid,
    pub model: String,
    pub endpoint_host: String,
    pub response_model: Option<String>,
    pub response_id: Option<String>,
    pub input: Value,
    pub instructions: String,
    pub candidates: Value,
    pub prompt_variant: String,
    pub prompt_version: i16,
    pub task_key: String,
    pub status: String,
    pub http_status: Option<i32>,
    pub raw_content: Option<String>,
    pub category: Option<String>,
    pub category_path: Option<Value>,
    pub error_code: Option<String>,
    pub error: Option<String>,
    pub latency_ms: i32,
    pub prompt_tokens: Option<i32>,
    pub completion_tokens: Option<i32>,
    pub overridden: bool,
    pub final_value: Option<String>,
}

const COLS: &str = concat!(
    "id, created_at, origin, run_id, row_number, step_id, step_name, output_column, attempt, ",
    "base_id, actor_id, connection_id, model, endpoint_host, response_model, response_id, ",
    "input, instructions, candidates, prompt_variant, prompt_version, task_key, status, ",
    "http_status, raw_content, category, category_path, error_code, error, latency_ms, ",
    "prompt_tokens, completion_tokens, overridden, final_value"
);

fn row_call(r: &sqlx::postgres::PgRow) -> Call {
    Call {
        id: r.get("id"),
        created_at: r.get("created_at"),
        origin: r.get("origin"),
        run_id: r.get("run_id"),
        row_number: r.get("row_number"),
        step_id: r.get("step_id"),
        step_name: r.get("step_name"),
        output_column: r.get("output_column"),
        attempt: r.get("attempt"),
        base_id: r.get("base_id"),
        actor_id: r.get("actor_id"),
        connection_id: r.get("connection_id"),
        model: r.get("model"),
        endpoint_host: r.get("endpoint_host"),
        response_model: r.get("response_model"),
        response_id: r.get("response_id"),
        input: r.get("input"),
        instructions: r.get("instructions"),
        candidates: r.get("candidates"),
        prompt_variant: r.get("prompt_variant"),
        prompt_version: r.get("prompt_version"),
        task_key: r.get("task_key"),
        status: r.get("status"),
        http_status: r.get("http_status"),
        raw_content: r.get("raw_content"),
        category: r.get("category"),
        category_path: r.get("category_path"),
        error_code: r.get("error_code"),
        error: r.get("error"),
        latency_ms: r.get("latency_ms"),
        prompt_tokens: r.get("prompt_tokens"),
        completion_tokens: r.get("completion_tokens"),
        overridden: r.get("overridden"),
        final_value: r.get("final_value"),
    }
}

/// 落一行。调用方负责在写失败时只 warn 不中断业务（方案 §3.4）。
pub async fn insert(meta: &PgPool, c: &NewCall) -> Result<Uuid, AppError> {
    let id = new_id();
    let raw_content = c.raw_content.as_deref().map(truncate_raw);
    sqlx::query(concat!(
        "INSERT INTO mt_meta.llm_call (",
        "id, origin, run_id, row_number, step_id, step_name, output_column, attempt, base_id, actor_id, ",
        "connection_id, model, endpoint_host, response_model, response_id, ",
        "input, instructions, candidates, prompt_variant, prompt_version, task_key, ",
        "status, http_status, raw_content, category, category_path, error_code, error, ",
        "latency_ms, prompt_tokens, completion_tokens) ",
        "VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, ",
        "$16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28, $29, $30, $31)"
    ))
    .bind(id)
    .bind(c.origin.as_str())
    .bind(c.run_id)
    .bind(c.row_number)
    .bind(&c.step_id)
    .bind(&c.step_name)
    .bind(&c.output_column)
    .bind(c.attempt)
    .bind(c.base_id)
    .bind(c.actor_id)
    .bind(c.connection_id)
    .bind(&c.model)
    .bind(&c.endpoint_host)
    .bind(&c.response_model)
    .bind(&c.response_id)
    .bind(&c.input)
    .bind(&c.instructions)
    .bind(&c.candidates)
    .bind(c.prompt_variant)
    .bind(c.prompt_version)
    .bind(&c.task_key)
    .bind(c.status.as_str())
    .bind(c.http_status)
    .bind(raw_content.as_deref())
    .bind(&c.category)
    .bind(&c.category_path)
    .bind(&c.error_code)
    .bind(&c.error)
    .bind(c.latency_ms)
    .bind(c.prompt_tokens)
    .bind(c.completion_tokens)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(id)
}

/// 按 id 取一行。
pub async fn get(meta: &PgPool, id: Uuid) -> Result<Option<Call>, AppError> {
    let sql = format!("SELECT {COLS} FROM mt_meta.llm_call WHERE id = $1");
    let row = sqlx::query(&sql)
        .bind(id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?;
    Ok(row.as_ref().map(row_call))
}

/// 一次运行里的调用记录，按时间先后（核对页 / 模型调用页用；分页筛选的列表见 list）。
pub async fn list_for_run(meta: &PgPool, run_id: Uuid) -> Result<Vec<Call>, AppError> {
    let sql =
        format!("SELECT {COLS} FROM mt_meta.llm_call WHERE run_id = $1 ORDER BY created_at, id");
    let rows = sqlx::query(&sql)
        .bind(run_id)
        .fetch_all(meta)
        .await
        .map_err(db_error)?;
    Ok(rows.iter().map(row_call).collect())
}

/// 列表 / 统计 / 导出共用的筛选；全是可选，None = 不限。
#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub run_id: Option<Uuid>,
    pub task_key: Option<String>,
    pub origin: Option<Origin>,
    pub connection_id: Option<Uuid>,
    pub status: Option<Status>,
    pub overridden: Option<bool>,
    pub base_id: Option<Uuid>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
}

/// 九个 `$n IS NULL OR col = $n`：绑定列表固定，sqlx 才能编译期检查类型。
const FILTER_SQL: &str = concat!(
    "($1::uuid IS NULL OR run_id = $1) AND ($2::text IS NULL OR task_key = $2) ",
    "AND ($3::text IS NULL OR origin = $3) AND ($4::uuid IS NULL OR connection_id = $4) ",
    "AND ($5::text IS NULL OR status = $5) AND ($6::boolean IS NULL OR overridden = $6) ",
    "AND ($7::timestamptz IS NULL OR created_at >= $7) AND ($8::timestamptz IS NULL OR created_at < $8) ",
    "AND ($9::uuid IS NULL OR base_id = $9)"
);

fn bind_filter<'q>(
    q: sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>,
    f: &'q Filter,
) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
    q.bind(f.run_id)
        .bind(f.task_key.as_deref())
        .bind(f.origin.map(Origin::as_str))
        .bind(f.connection_id)
        .bind(f.status.map(Status::as_str))
        .bind(f.overridden)
        .bind(f.from)
        .bind(f.to)
        .bind(f.base_id)
}

/// 按任务（task_key）汇总的一行。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskStats {
    pub task_key: String,
    /// 自动化节点名 / 导入方案步骤 id（最近一次调用）
    pub step_name: Option<String>,
    pub output_column: String,
    pub origin: String,
    /// 候选数（最近一次调用）
    pub candidates: i32,
    pub calls: i64,
    pub success: i64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub prompt_tokens: Option<i64>,
    pub completion_tokens: Option<i64>,
    pub overridden: i64,
    pub last_called: DateTime<Utc>,
}

/// 总计。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub calls: i64,
    pub success: i64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub prompt_tokens: Option<i64>,
    pub completion_tokens: Option<i64>,
    pub overridden: i64,
}

impl Summary {
    pub fn success_rate(&self) -> f64 {
        if self.calls == 0 {
            0.0
        } else {
            self.success as f64 / self.calls as f64
        }
    }

    pub fn overridden_rate(&self) -> f64 {
        if self.success == 0 {
            0.0
        } else {
            self.overridden as f64 / self.success as f64
        }
    }
}

const AGG: &str = concat!(
    "count(*) AS calls, count(*) FILTER (WHERE status = 'success') AS success, ",
    "coalesce(percentile_cont(0.5) WITHIN GROUP (ORDER BY latency_ms), 0) AS p50_ms, ",
    "coalesce(percentile_cont(0.95) WITHIN GROUP (ORDER BY latency_ms), 0) AS p95_ms, ",
    "sum(prompt_tokens) AS prompt_tokens, sum(completion_tokens) AS completion_tokens, ",
    "count(*) FILTER (WHERE overridden) AS overridden"
);

/// 按任务汇总 + 总计。任务行最多 200 个（按调用次数降序）。
pub async fn stats(meta: &PgPool, f: &Filter) -> Result<(Vec<TaskStats>, Summary), AppError> {
    let tasks_sql = format!(
        concat!(
            "SELECT task_key, ",
            "(array_agg(coalesce(step_name, step_id) ORDER BY created_at DESC))[1] AS step_name, ",
            "(array_agg(output_column ORDER BY created_at DESC))[1] AS output_column, ",
            "(array_agg(origin ORDER BY created_at DESC))[1] AS origin, ",
            "(array_agg(jsonb_array_length(candidates) ORDER BY created_at DESC))[1] AS candidates, ",
            "{AGG}, max(created_at) AS last_called ",
            "FROM mt_meta.llm_call WHERE {FILTER_SQL} GROUP BY task_key ORDER BY calls DESC, task_key LIMIT 200"
        ),
        AGG = AGG,
        FILTER_SQL = FILTER_SQL
    );
    let mut q = sqlx::query(&tasks_sql);
    q = bind_filter(q, f);
    let tasks: Vec<TaskStats> = q
        .fetch_all(meta)
        .await
        .map_err(db_error)?
        .iter()
        .map(task_stats)
        .collect();

    let total_sql = format!("SELECT {AGG} FROM mt_meta.llm_call WHERE {FILTER_SQL}");
    let mut q = sqlx::query(&total_sql);
    q = bind_filter(q, f);
    let row = q.fetch_one(meta).await.map_err(db_error)?;
    let total = Summary {
        calls: row.get("calls"),
        success: row.get("success"),
        p50_ms: row.get("p50_ms"),
        p95_ms: row.get("p95_ms"),
        prompt_tokens: row.get("prompt_tokens"),
        completion_tokens: row.get("completion_tokens"),
        overridden: row.get("overridden"),
    };
    Ok((tasks, total))
}

fn task_stats(r: &sqlx::postgres::PgRow) -> TaskStats {
    TaskStats {
        task_key: r.get("task_key"),
        step_name: r.get("step_name"),
        output_column: r.get("output_column"),
        origin: r.get("origin"),
        candidates: r.get("candidates"),
        calls: r.get("calls"),
        success: r.get("success"),
        p50_ms: r.get("p50_ms"),
        p95_ms: r.get("p95_ms"),
        prompt_tokens: r.get("prompt_tokens"),
        completion_tokens: r.get("completion_tokens"),
        overridden: r.get("overridden"),
        last_called: r.get("last_called"),
    }
}

/// 一页，按 id 升序（UUIDv7 按时间有序）；cursor = 上一页最后一行的 id。
pub async fn page(
    meta: &PgPool,
    f: &Filter,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Call>, AppError> {
    let sql = format!(
        "SELECT {COLS} FROM mt_meta.llm_call WHERE {FILTER_SQL} AND ($10::uuid IS NULL OR id > $10) ORDER BY id LIMIT $11"
    );
    let mut q = sqlx::query(&sql);
    q = bind_filter(q, f).bind(after).bind(limit);
    let rows = q.fetch_all(meta).await.map_err(db_error)?;
    Ok(rows.iter().map(row_call).collect())
}

/// 这一行这一列已经调过几次（attempt = 已有最大值 + 1 用）；没调过返回 0。
pub async fn max_attempt(
    meta: &PgPool,
    run_id: Uuid,
    row_number: i64,
    output_column: &str,
) -> Result<i16, AppError> {
    let n: Option<i16> = sqlx::query_scalar(
        "SELECT max(attempt) FROM mt_meta.llm_call \
         WHERE run_id = $1 AND row_number = $2 AND output_column = $3",
    )
    .bind(run_id)
    .bind(row_number)
    .bind(output_column)
    .fetch_one(meta)
    .await
    .map_err(db_error)?;
    Ok(n.unwrap_or(0))
}

/// 核对页把模型给的类别改了：该 (run, row, column) **最新一次 attempt** 的行标成 overridden，记下改成了什么（方案 §3.5）。
/// 旧行（更早的 attempt）不动——那是上一次失败 / 被替换的记录。返回改了几行。
pub async fn mark_overridden(
    meta: &PgPool,
    run_id: Uuid,
    row_number: i64,
    output_column: &str,
    final_value: &str,
) -> Result<u64, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let done = sqlx::query(
        "UPDATE mt_meta.llm_call SET overridden = true, final_value = $4 \
         WHERE (run_id, row_number, output_column, attempt) IN ( \
             SELECT run_id, row_number, output_column, max(attempt) FROM mt_meta.llm_call \
             WHERE run_id = $1 AND row_number = $2 AND output_column = $3 GROUP BY 1, 2, 3) \
           AND run_id = $1 AND row_number = $2 AND output_column = $3",
    )
    .bind(run_id)
    .bind(row_number)
    .bind(output_column)
    .bind(final_value)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    if done.rows_affected() > 0 {
        let base_id: Option<Option<Uuid>> = sqlx::query_scalar(
            "SELECT base_id FROM mt_meta.llm_call WHERE run_id = $1 AND row_number = $2 AND output_column = $3 LIMIT 1",
        )
        .bind(run_id)
        .bind(row_number)
        .bind(output_column)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;
        crate::audit::log(
            &mut tx,
            crate::audit::entry(
                crate::audit::action::OVERRIDE,
                crate::audit::target::LLM_CALL,
            )
            .base(base_id.flatten())
            .after(serde_json::json!({
                "runId": run_id, "rowNumber": row_number, "outputColumn": output_column,
                "finalValue": final_value, "rows": done.rows_affected(),
            })),
        )
        .await?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(done.rows_affected())
}

/// 按保留期清理，一批最多 500 行；积压很多时下一轮再清。
pub async fn prune(pool: &PgPool, before: DateTime<Utc>) -> Result<u64, AppError> {
    prune_with(pool, before, None).await
}

/// 带归档目标的清理（方案 §7）：有目标就先归档再删，写不进去这一批不删。
pub async fn prune_with(
    pool: &PgPool,
    before: DateTime<Utc>,
    archiver: Option<&dyn crate::audit::Archiver>,
) -> Result<u64, AppError> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let expired: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM mt_meta.llm_call WHERE created_at < $1 \
         ORDER BY created_at LIMIT 500 FOR UPDATE SKIP LOCKED",
    )
    .bind(before)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let deleted = crate::audit::prune_rows(
        &mut tx,
        crate::audit::Chain::LlmCall,
        "mt_meta.llm_call",
        &expired,
        archiver,
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(deleted)
}
