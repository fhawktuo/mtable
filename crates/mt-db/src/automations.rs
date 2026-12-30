//! 自动化（合同 docs/API-M3.md §4）：配置的增改删、发布与草稿、运行日志的入队 / 认领 / 写回。
//!
//! 事件 → 候选运行的扇出在 mt_meta.fan_out_automations()（迁移 0006），由 history::drain_once 在事件落表的
//! 同一个事务里调用（[fan_out_tx]）；紧接着 [urune_unmatched_tx] 按事件的 after / before 求触发条件，
//! 删掉不满足的候选。执行在 mt-worker；这里只管排队、认领、记结果。全部用运行期查询（原因见 dashboards.rs）。

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use mt_core::automation::{
    Automation, AutomationInput, ParsedVersion, PatchAutomation, RefCtx, Run, RunError, RunStatus,
    RunTiming, RunTrigger, Step, StepConfig, StepResult, To, Trigger, TriggerConfig, TriggerType,
    clean_description, clean_name, flow_definition, validate_refs,
};
use mt_core::error::{AppError, ErrorCode};
use mt_core::field::{FieldType, invalid};
use mt_core::history::Cursor;
use mt_core::meta::ViewKind;
use mt_core::new_id;
use mt_core::query::{Param, QueryCtx, SelectSql, compile_filter};
use mt_core::record::TableSchema;
use mt_core::time;
use serde_json::{Value, json};
use sqlx::postgres::PgPool;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::error::{db_error, not_found};

/// 运行日志默认保留多少天（MT_RUN_RETENTION_DAYS）
pub const DEFAULT_RUN_RETENTION_DAYS: i64 = 30;
/// 过期日志一次最多删这么多行
const PRUNE_BATCH: i64 = 5000;

// ───────────── 自动化 ─────────────

/// 对外的 trigger / steps 是**编辑中的版本**（有草稿取草稿）；live_trigger 是线上的，算节拍要用它。
const AUTO_COLS: &str = "a.id, a.base_id, \
     CASE WHEN a.draft_steps IS NULL THEN a.table_id ELSE COALESCE(a.draft_table_id, a.table_id) END AS table_id, \
     a.table_id AS live_table_id, a.name, a.description, \
     CASE WHEN a.draft_trigger IS NULL THEN a.trigger ELSE a.draft_trigger END AS trigger, \
     CASE WHEN a.draft_steps IS NULL THEN a.steps ELSE a.draft_steps END AS steps, \
     CASE WHEN a.draft_steps IS NULL THEN a.graph ELSE a.draft_graph END AS graph, \
     a.graph AS live_graph, a.steps AS live_steps, a.trigger AS live_trigger, a.active, a.published_at, (a.draft_trigger IS NOT NULL) AS has_draft, \
     a.next_run_at";
const LAST_RUN_JOIN: &str = "LEFT JOIN LATERAL (SELECT r.created_at AS at, r.status \
     FROM mt_meta.automation_run r WHERE r.automation_id = a.id \
     ORDER BY r.created_at DESC, r.id DESC LIMIT 1) lr ON TRUE";
const LAST_RUN_COLS: &str =
    "lr.at AS last_run_at, lr.status AS last_run_status, a.created_at, a.updated_at";

#[derive(Debug, sqlx::FromRow)]
struct Row {
    id: Uuid,
    base_id: Uuid,
    table_id: Uuid,
    live_table_id: Uuid,
    name: String,
    description: Option<String>,
    trigger: Value,
    steps: Value,
    live_steps: Value,
    graph: Option<Value>,
    live_graph: Option<Value>,
    live_trigger: Value,
    active: bool,
    published_at: Option<DateTime<Utc>>,
    has_draft: bool,
    next_run_at: Option<DateTime<Utc>>,
    last_run_at: Option<DateTime<Utc>>,
    last_run_status: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

fn corrupt(id: Uuid, what: &str, e: impl std::fmt::Display) -> AppError {
    AppError::internal(format!("自动化 {id} 的 {what}读不回来：{e}"))
}

fn steps_from(raw: &Value) -> Result<Vec<Step>, AppError> {
    let arr = raw
        .as_array()
        .ok_or_else(|| invalid("steps", "必须是数组"))?;
    Step::from_values(arr)
}

/// 待核对的运行按原版本继续，保留当前的归属、启停和权限检查。
/// 返回 true 表示当前发布版已不同。损坏的定义不得部分覆盖线上配置。
pub fn restore_flow_definition(
    auto: &mut Automation,
    definition: &Value,
) -> Result<bool, AppError> {
    if &flow_definition(auto) == definition {
        return Ok(false);
    }
    let damaged = || invalid("runId", "运行版本损坏，无法继续核对");
    let frozen = Automation {
        table_id: serde_json::from_value(definition["tableId"].clone()).map_err(|_| damaged())?,
        trigger: serde_json::from_value(definition["trigger"].clone()).map_err(|_| damaged())?,
        steps: steps_from(&definition["steps"]).map_err(|_| damaged())?,
        graph: None,
        ..auto.clone()
    };
    if &flow_definition(&frozen) != definition {
        return Err(damaged());
    }
    *auto = frozen;
    Ok(true)
}

impl Row {
    /// live = true 取线上版本（执行、算节拍用）；false 取编辑中的版本（对外展示用）。
    fn into_auto(self, live: bool) -> Result<Automation, AppError> {
        let raw = if live {
            self.live_trigger
        } else {
            self.trigger
        };
        let trigger: Trigger =
            serde_json::from_value(raw).map_err(|e| corrupt(self.id, "trigger ", e))?;
        let steps = steps_from(if live { &self.live_steps } else { &self.steps })
            .map_err(|e| corrupt(self.id, "steps ", e.message))?;
        let graph = if live { self.live_graph } else { self.graph }
            .map(|v| serde_json::from_value(v).map_err(|e| corrupt(self.id, "graph ", e)))
            .transpose()?;
        Ok(Automation {
            id: self.id,
            base_id: self.base_id,
            table_id: if live {
                self.live_table_id
            } else {
                self.table_id
            },
            name: self.name,
            description: self.description,
            trigger,
            steps,
            graph,
            active: self.active,
            published_at: self.published_at,
            has_draft: self.has_draft,
            last_run_at: self.last_run_at,
            last_run_status: self.last_run_status.and_then(|s| RunStatus::parse(&s)),
            next_run_at: self.next_run_at,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }

    fn live_trigger(&self) -> Result<Trigger, AppError> {
        serde_json::from_value(self.live_trigger.clone())
            .map_err(|e| corrupt(self.id, "trigger ", e))
    }
}

/// 读一条自动化。lock = true 时锁行（写在事务里用），不带最近一次运行。
async fn fetch_one(
    conn: impl sqlx::Executor<'_, Database = Postgres>,
    id: Uuid,
    lock: bool,
    tail: &str,
) -> Result<Row, AppError> {
    let sql = if lock {
        format!(
            "SELECT {AUTO_COLS}, NULL::timestamptz AS last_run_at, NULL::text AS last_run_status, \
             a.created_at, a.updated_at FROM mt_meta.automation a \
             WHERE a.id = $1 AND a.deleted_at IS NULL FOR UPDATE"
        )
    } else {
        format!(
            "SELECT {AUTO_COLS}, {LAST_RUN_COLS} FROM mt_meta.automation a {LAST_RUN_JOIN} {tail}"
        )
    };
    sqlx::query_as::<_, Row>(&sql)
        .bind(id)
        .fetch_optional(conn)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("自动化"))
}

pub async fn list(meta: &PgPool, base_id: Uuid) -> Result<Vec<Automation>, AppError> {
    let sql = format!(
        "SELECT {AUTO_COLS}, {LAST_RUN_COLS} FROM mt_meta.automation a {LAST_RUN_JOIN} \
         WHERE a.base_id = $1 AND a.deleted_at IS NULL ORDER BY a.created_at, a.id"
    );
    sqlx::query_as::<_, Row>(&sql)
        .bind(base_id)
        .fetch_all(meta)
        .await
        .map_err(db_error)?
        .into_iter()
        .map(|r| r.into_auto(false))
        .collect()
}

/// 对外的形状：编辑中的版本。
pub async fn get(meta: &PgPool, id: Uuid) -> Result<Automation, AppError> {
    fetch_one(meta, id, false, "WHERE a.id = $1 AND a.deleted_at IS NULL")
        .await?
        .into_auto(false)
}

/// 线上版本（已发布的那份；没发布过就是正在编辑的）。执行与按钮点击用。
pub async fn get_live(meta: &PgPool, id: Uuid) -> Result<Automation, AppError> {
    fetch_one(meta, id, false, "WHERE a.id = $1 AND a.deleted_at IS NULL")
        .await?
        .into_auto(true)
}

async fn lock(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<Row, AppError> {
    fetch_one(&mut **tx, id, true, "").await
}

fn next_run_at(trigger: &Trigger, tz: Tz) -> Option<DateTime<Utc>> {
    trigger.next_run(time::now_ms(), tz)
}

fn steps_json(steps: &[Step]) -> Value {
    Value::Array(steps.iter().map(Step::to_value).collect())
}

// ───────────── 引用校验要用的库内上下文 ─────────────

pub struct RefData {
    /// 触发器的上下文表
    pub ctx_schema: TableSchema,
    /// 上下文表的表单视图
    pub form_views: HashSet<Uuid>,
    /// 这个 Base 下每张表的字段
    pub schemas: HashMap<Uuid, TableSchema>,
    /// 这个 Base 中当前可选的通知收件人
    pub users: HashSet<Uuid>,
}

/// 取校验要用的三样东西。上下文表不存在 → 404；不属于这个 Base → 400。
pub async fn load_ref_data(
    meta: &PgPool,
    base_id: Uuid,
    ctx_table_id: Uuid,
) -> Result<RefData, AppError> {
    let table = crate::tables::get(meta, ctx_table_id).await?;
    if table.base_id != base_id {
        return Err(invalid("tableId", "这张表不属于这个数据空间"));
    }
    let ctx_schema = table.schema();
    let form_views = crate::views::list_views(meta, ctx_table_id)
        .await?
        .into_iter()
        .filter(|v| v.kind == ViewKind::Form)
        .map(|v| v.id)
        .collect();
    let mut schemas = HashMap::new();
    for t in crate::tables::list_by_base(meta, base_id).await? {
        schemas.insert(t.id, t.schema());
    }
    let workspace_id = crate::bases::workspace_of(meta, base_id)
        .await?
        .ok_or_else(|| AppError::new(ErrorCode::ResourceNotFound, "数据空间不存在"))?;
    let users = crate::auth::list_members(meta, workspace_id)
        .await?
        .into_iter()
        .map(|m| m.user_id)
        .collect();
    Ok(RefData {
        ctx_schema,
        form_views,
        schemas,
        users,
    })
}

/// 表 / 字段 / 视图是否都对得上（合同 §4.6）。
pub fn check_refs(v: &ParsedVersion, refs: &RefData) -> Result<(), AppError> {
    let schema_of = |id: Uuid| refs.schemas.get(&id).cloned();
    validate_refs(
        &v.trigger,
        &v.steps,
        &RefCtx {
            ctx_schema: &refs.ctx_schema,
            form_views: &refs.form_views,
            schema_of: &schema_of,
        },
    )?;
    validate_notification_users(&v.steps, &refs.users, "steps")
}

fn validate_notification_users(
    steps: &[Step],
    users: &HashSet<Uuid>,
    path: &str,
) -> Result<(), AppError> {
    for (index, step) in steps.iter().enumerate() {
        let step_path = format!("{path}[{index}].config");
        match &step.config {
            StepConfig::SendNotification {
                to: To::Users { user_ids },
                ..
            } => {
                for (recipient_index, user_id) in user_ids.iter().enumerate() {
                    if !users.contains(user_id) {
                        return Err(invalid(
                            &format!("{step_path}.to.userIds[{recipient_index}]"),
                            "收件人必须是这个数据空间中的有效成员",
                        ));
                    }
                }
            }
            StepConfig::Branch {
                then_steps,
                else_steps,
                ..
            } => {
                validate_notification_users(then_steps, users, &format!("{step_path}.thenSteps"))?;
                validate_notification_users(else_steps, users, &format!("{step_path}.elseSteps"))?;
            }
            StepConfig::Loop { steps, .. } => {
                validate_notification_users(steps, users, &format!("{step_path}.steps"))?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// 新建。一开始就是「编辑中、未发布、停用」（合同 §4.1）。
pub async fn create(
    meta: &PgPool,
    base_id: Uuid,
    user: Uuid,
    input: AutomationInput,
    allow_private: bool,
) -> Result<Automation, AppError> {
    crate::bases::get(meta, base_id).await?;
    let refs = load_ref_data(meta, base_id, input.table_id).await?;
    let v = input.parse(&refs.ctx_schema, allow_private)?;
    check_refs(&v, &refs)?;
    let id = new_id();
    check_calls(meta, base_id, id, &v.steps).await?;
    sqlx::query(
        "INSERT INTO mt_meta.automation \
         (id, base_id, table_id, name, description, trigger, steps, active, published_at, next_run_at, \
          created_by, graph, created_at, updated_at) \
          VALUES ($1, $2, $3, $4, $5, $6, $7, false, NULL, NULL, $8, $9, now(), now())",
    )
    .bind(id)
    .bind(base_id)
    .bind(v.table_id)
    .bind(v.name)
    .bind(v.description)
    .bind(json!(v.trigger.to_value()))
    .bind(steps_json(&v.steps))
    .bind(user)
    .bind(v.graph.as_ref().map(|g| json!(g)))
    .execute(meta)
    .await
    .map_err(db_error)?;
    get(meta, id).await
}

/// 整体替换（PUT）。发布过之后，触发器与步骤进草稿；名称与描述立即生效。
pub async fn replace(
    meta: &PgPool,
    id: Uuid,
    input: AutomationInput,
    allow_private: bool,
    tz: Tz,
) -> Result<Automation, AppError> {
    let current = get(meta, id).await?;
    let refs = load_ref_data(meta, current.base_id, input.table_id).await?;
    let v = input.parse(&refs.ctx_schema, allow_private)?;
    check_refs(&v, &refs)?;
    check_calls(meta, current.base_id, id, &v.steps).await?;
    let mut tx = meta.begin().await.map_err(db_error)?;
    let row = lock(&mut tx, id).await?;
    if row.published_at.is_none() {
        // 还没发布：直接改线上（其实也是唯一的一份）
        sqlx::query(
            "UPDATE mt_meta.automation \
             SET table_id = $2, name = $3, description = $4, trigger = $5, steps = $6, \
                 next_run_at = $7, graph = $8, updated_at = now() \
             WHERE id = $1",
        )
        .bind(id)
        .bind(v.table_id)
        .bind(v.name)
        .bind(v.description)
        .bind(json!(v.trigger.to_value()))
        .bind(steps_json(&v.steps))
        .bind(next_run_at(&v.trigger, tz))
        .bind(v.graph.as_ref().map(|g| json!(g)))
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    } else {
        sqlx::query(
            "UPDATE mt_meta.automation \
             SET name = $2, description = $3, draft_trigger = $4, draft_steps = $5, draft_graph = $6, draft_table_id = $7, updated_at = now() \
             WHERE id = $1",
        )
        .bind(id)
        .bind(v.name)
        .bind(v.description)
        .bind(json!(v.trigger.to_value()))
        .bind(steps_json(&v.steps))
        .bind(v.graph.as_ref().map(|g| json!(g)))
        .bind(v.table_id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;
    get(meta, id).await
}

/// 改名、改描述、启停。没发布的不能启用（409 AUTOMATION_NOT_PUBLISHED）。
pub async fn patch(
    meta: &PgPool,
    id: Uuid,
    patch: PatchAutomation,
    tz: Tz,
) -> Result<Automation, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let row = lock(&mut tx, id).await?;
    let name = match patch.name.into_opt() {
        None => row.name.clone(),
        Some(s) => clean_name(&s)?,
    };
    let description = match patch.description.into_opt() {
        None => row.description.clone(),
        Some(d) => clean_description(Some(&d))?,
    };
    let active = patch.active.unwrap_or(row.active);
    if active && row.published_at.is_none() {
        return Err(AppError::new(
            ErrorCode::AutomationNotPublished,
            "还没发布的自动化不能启用：先发布，再打开开关",
        ));
    }
    // 刚打开的定时自动化如果没有节拍，从现在算一个
    let next_run_at = match row.next_run_at {
        Some(at) => Some(at),
        None if active && !row.active => next_run_at(&row.live_trigger()?, tz),
        None => None,
    };
    sqlx::query(
        "UPDATE mt_meta.automation \
         SET name = $2, description = $3, active = $4, next_run_at = $5, updated_at = now() \
         WHERE id = $1",
    )
    .bind(id)
    .bind(name.clone())
    .bind(description.clone())
    .bind(active)
    .bind(next_run_at)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::UPDATE, crate::audit::target::AUTOMATION)
            .base(Some(row.base_id))
            .of(Some(id))
            .in_table(row.table_id)
            .named(name.clone())
            .before(serde_json::json!({ "name": row.name, "description": row.description, "active": row.active }))
            .after(serde_json::json!({ "name": name, "description": description, "active": active }))
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    get(meta, id).await
}

/// 发布：草稿（没发布过时就是正在编辑的那份）覆盖线上版本，草稿清空。发布前再按此刻的库校验一次引用。
pub async fn publish(meta: &PgPool, id: Uuid, tz: Tz) -> Result<Automation, AppError> {
    let current = get(meta, id).await?;
    if current.published_at.is_some() && !current.has_draft {
        return Ok(current);
    }
    let refs = load_ref_data(meta, current.base_id, current.table_id).await?;
    check_refs(
        &ParsedVersion {
            table_id: current.table_id,
            name: current.name.clone(),
            description: current.description.clone(),
            trigger: current.trigger.clone(),
            steps: current.steps.clone(),
            graph: current.graph.clone(),
        },
        &refs,
    )?;
    let mut tx = meta.begin().await.map_err(db_error)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 47))")
        .bind(current.base_id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    validate_calls(&mut tx, current.base_id, id, &current.steps).await?;
    let row = lock(&mut tx, id).await?;
    if row.published_at.is_some() && !row.has_draft {
        tx.rollback().await.map_err(db_error)?;
        return get(meta, id).await;
    }
    let locked = row.into_auto(false)?;
    if current.table_id != locked.table_id
        || current.trigger != locked.trigger
        || current.steps != locked.steps
        || current.graph != locked.graph
    {
        return Err(AppError::new(
            ErrorCode::WriteConflict,
            "自动化草稿在发布期间已变更，请重新检查后发布",
        ));
    }
    let next = if locked.active {
        next_run_at(&locked.trigger, tz)
    } else {
        locked.next_run_at
    };
    sqlx::query(
        "UPDATE mt_meta.automation \
         SET trigger = $2, steps = $3, graph = $5, table_id = $6, draft_trigger = NULL, draft_steps = NULL, draft_graph = NULL, draft_table_id = NULL, published_at = now(), \
             next_run_at = $4, updated_at = now() \
         WHERE id = $1",
    )
    .bind(id)
    .bind(json!(locked.trigger.to_value()))
    .bind(steps_json(&locked.steps))
    .bind(next)
    .bind(locked.graph.as_ref().map(|g| json!(g)))
    .bind(locked.table_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    // T3：入站 Webhook 的端点跟着线上的触发器走——发布时刷新输入字段快照与保留期
    if let TriggerConfig::WebhookReceived {
        fields,
        retention_days,
        ..
    } = &locked.trigger.config
    {
        crate::hook_endpoints::sync_fields_tx(&mut tx, id, fields, *retention_days).await?;
    }
    crate::audit::log(
        &mut tx,
        crate::audit::entry(
            crate::audit::action::PUBLISH,
            crate::audit::target::AUTOMATION,
        )
        .base(Some(locked.base_id))
        .of(Some(id))
        .in_table(locked.table_id)
        .named(locked.name.clone()),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    get(meta, id).await
}

/// 丢掉草稿，回到线上版本。没有草稿也照样 200（合同 §4.5）；自动化不存在 → 404。
pub async fn delete_draft(meta: &PgPool, id: Uuid) -> Result<Automation, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let row = lock(&mut tx, id).await?;
    sqlx::query(
        "UPDATE mt_meta.automation SET draft_trigger = NULL, draft_steps = NULL, draft_graph = NULL, draft_table_id = NULL, updated_at = now() \
         WHERE id = $1 AND draft_steps IS NOT NULL",
    )
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(
            crate::audit::action::UNPUBLISH,
            crate::audit::target::AUTOMATION,
        )
        .base(Some(row.base_id))
        .of(Some(id))
        .in_table(row.table_id)
        .named(row.name.clone())
        .after(serde_json::json!({ "draftDiscarded": true })),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    get(meta, id).await
}

/// 软删。排队中的运行由 worker 下一轮收掉。
pub async fn delete(meta: &PgPool, id: Uuid) -> Result<(), AppError> {
    let n = sqlx::query(
        "UPDATE mt_meta.automation SET deleted_at = now(), updated_at = now() \
         WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .execute(meta)
    .await
    .map_err(db_error)?
    .rows_affected();
    if n == 0 {
        return Err(not_found("自动化"));
    }
    Ok(())
}

/// 删表 / 删 Base 时把自动化一起软删（在各自的删除事务里调用）。
pub async fn soft_delete_by_table(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE mt_meta.automation SET deleted_at = $2, updated_at = $2 \
         WHERE table_id = $1 AND deleted_at IS NULL",
    )
    .bind(table_id)
    .bind(now)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

pub async fn soft_delete_by_base(
    tx: &mut Transaction<'_, Postgres>,
    base_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE mt_meta.automation SET deleted_at = $2, updated_at = $2 \
         WHERE base_id = $1 AND deleted_at IS NULL",
    )
    .bind(base_id)
    .bind(now)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

// ───────────── 运行日志 ─────────────

const RUN_COLS: &str = "id, automation_id, status, trigger, steps, error, created_by, created_at, started_at, finished_at";

#[derive(Debug, sqlx::FromRow)]
struct RunRow {
    id: Uuid,
    automation_id: Uuid,
    status: String,
    trigger: Value,
    steps: Value,
    error: Option<Value>,
    created_by: Option<Uuid>,
    created_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
}

impl RunRow {
    fn into_run(self) -> Result<Run, AppError> {
        let status = RunStatus::parse(&self.status)
            .ok_or_else(|| corrupt(self.automation_id, "运行状态 ", &self.status))?;
        Ok(Run {
            id: self.id,
            automation_id: self.automation_id,
            status,
            trigger: serde_json::from_value(self.trigger)
                .map_err(|e| corrupt(self.automation_id, "运行 trigger ", e))?,
            steps: serde_json::from_value(self.steps)
                .map_err(|e| corrupt(self.automation_id, "运行 steps ", e))?,
            error: serde_json::from_value(self.error.unwrap_or(Value::Null))
                .map_err(|e| corrupt(self.automation_id, "运行 error ", e))?,
            created_at: self.created_at,
            started_at: self.started_at,
            finished_at: self.finished_at,
        })
    }
}

pub fn fill_vars(
    trigger: &Trigger,
    given: HashMap<String, String>,
) -> Result<HashMap<String, String>, AppError> {
    let mut out = HashMap::new();
    for v in trigger.variables() {
        let value = given
            .get(&v.key)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| (!v.default.is_empty()).then(|| v.default.clone()));
        if value.as_ref().is_some_and(|s| s.len() > 2000) {
            return Err(invalid("vars", format!("变量 {} 的值太长", v.key)));
        }
        if let Some(value) = value {
            out.insert(v.key.clone(), value);
        } else if v.required {
            return Err(invalid("vars", format!("请填写变量：{}", v.key)));
        }
    }
    if let Some(k) = given
        .keys()
        .find(|k| !trigger.variables().iter().any(|v| &v.key == *k))
    {
        return Err(invalid("vars", format!("变量 {k} 没有在触发器里定义")));
    }
    Ok(out)
}

fn calls(steps: &[Step]) -> Vec<(Uuid, &HashMap<String, String>)> {
    let mut out = Vec::new();
    for step in steps {
        match &step.config {
            StepConfig::RunAutomation {
                automation_id,
                variables,
            } => out.push((*automation_id, variables)),
            StepConfig::Branch {
                then_steps,
                else_steps,
                ..
            } => {
                out.extend(calls(then_steps));
                out.extend(calls(else_steps));
            }
            StepConfig::Loop { steps, .. } => out.extend(calls(steps)),
            _ => {}
        }
    }
    out
}

async fn check_calls(meta: &PgPool, base: Uuid, id: Uuid, steps: &[Step]) -> Result<(), AppError> {
    if calls(steps).is_empty() {
        return Ok(());
    }
    let mut tx = meta.begin().await.map_err(db_error)?;
    validate_calls(&mut tx, base, id, steps).await?;
    tx.commit().await.map_err(db_error)
}

// 只遍历当前版本可达的线上规则，发布时按 Base 串行，避免并发互指。
async fn validate_calls(
    tx: &mut Transaction<'_, Postgres>,
    base: Uuid,
    id: Uuid,
    steps: &[Step],
) -> Result<(), AppError> {
    let mut pending = vec![(id, steps.to_vec(), vec![id])];
    while let Some((_, steps, path)) = pending.pop() {
        for (target, vars) in calls(&steps) {
            if path.contains(&target) || path.len() >= 3 {
                return Err(invalid("automationId", "不能循环调用或超过三层"));
            }
            let (raw,children):(Value,Value)=sqlx::query_as("SELECT trigger, steps FROM mt_meta.automation WHERE id=$1 AND base_id=$2 AND active AND published_at IS NOT NULL AND deleted_at IS NULL AND trigger->>'type'='manual'")
                .bind(target).bind(base).fetch_optional(&mut **tx).await.map_err(db_error)?.ok_or_else(|| invalid("automationId","只能调用本空间已发布且启用的手动规则"))?;
            let trigger = Trigger::parse(&raw)?;
            fill_vars(&trigger, vars.clone())?;
            let mut next = path.clone();
            next.push(target);
            pending.push((target, steps_from(&children)?, next));
        }
    }
    Ok(())
}

pub async fn enqueue_child(
    meta: &PgPool,
    parent: Uuid,
    step: &str,
    target: Uuid,
    vars: HashMap<String, String>,
) -> Result<Uuid, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let (base,root,src,mut path):(Uuid,Uuid,Uuid,Vec<Uuid>)=sqlx::query_as("SELECT base_id,coalesce(root_run_id,id),automation_id,call_path FROM mt_meta.automation_run WHERE id=$1 FOR UPDATE")
        .bind(parent).fetch_one(&mut *tx).await.map_err(db_error)?;
    if let Some(id) = sqlx::query_scalar(
        "SELECT id FROM mt_meta.automation_run WHERE parent_run_id=$1 AND parent_step=$2",
    )
    .bind(parent)
    .bind(step)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    {
        return Ok(id);
    }
    if path.is_empty() {
        path.push(src);
    }
    if path.len() >= 3 || path.contains(&target) {
        return Err(invalid("automationId", "禁止循环调用或超过三层"));
    }
    path.push(target);
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 48))")
        .bind(root.to_string())
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM mt_meta.automation_run WHERE root_run_id=$1")
            .bind(root)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    if count >= 100 {
        return Err(invalid("automationId", "同一调用链最多启动 100 次"));
    }
    let (raw,owner):(Value,Option<Uuid>)=sqlx::query_as("SELECT trigger,created_by FROM mt_meta.automation WHERE id=$1 AND base_id=$2 AND active AND published_at IS NOT NULL AND deleted_at IS NULL AND trigger->>'type'='manual' FOR UPDATE")
        .bind(target).bind(base).fetch_optional(&mut *tx).await.map_err(db_error)?.ok_or_else(||invalid("automationId","目标规则不可用"))?;
    let owner = owner.ok_or_else(|| invalid("automationId", "目标规则没有执行人"))?;
    // 同一事务复核，避免并发子任务占满连接池后互等第二条连接。
    let role=sqlx::query_scalar::<_,String>("SELECT m.role FROM mt_meta.workspace_member m JOIN mt_meta.app_user u ON u.id=m.user_id WHERE m.workspace_id=$1 AND m.user_id=$2 AND u.status='active' AND u.deleted_at IS NULL")
        .bind(crate::DEFAULT_WORKSPACE_ID).bind(owner).fetch_optional(&mut *tx).await.map_err(db_error)?
        .as_deref().and_then(mt_core::role::Role::parse).filter(|r|*r>=mt_core::role::Role::Editor)
        .ok_or_else(||AppError::new(mt_core::ErrorCode::Forbidden,"执行人已无编辑权限"))?;
    crate::permissions::require_full_in(&mut *tx, role, Some(base)).await?;
    let vars = fill_vars(&Trigger::parse(&raw)?, vars)?;
    let child = enqueue_tx(
        &mut tx,
        target,
        &RunTrigger::new(TriggerType::Manual),
        Some(owner),
    )
    .await?;
    sqlx::query("UPDATE mt_meta.automation_run SET parent_run_id=$2,root_run_id=$3,call_path=$4,parent_step=$5 WHERE id=$1").bind(child).bind(parent).bind(root).bind(path).bind(step).execute(&mut *tx).await.map_err(db_error)?;
    sqlx::query("INSERT INTO mt_meta.automation_run_input(run_id,payload) VALUES ($1,$2)")
        .bind(child)
        .bind(json!({"vars":vars}))
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(child)
}

/// 在事务里排一条队。自动化已删 → 404。
pub(crate) async fn enqueue_tx(
    tx: &mut Transaction<'_, Postgres>,
    automation_id: Uuid,
    t: &RunTrigger,
    user: Option<Uuid>,
) -> Result<Uuid, AppError> {
    let id = new_id();
    let n = sqlx::query(
        "INSERT INTO mt_meta.automation_run (id, automation_id, base_id, status, trigger, created_by, created_at) \
         SELECT $1, a.id, a.base_id, 'queued', $2, $3, now() \
         FROM mt_meta.automation a WHERE a.id = $4 AND a.deleted_at IS NULL",
    )
    .bind(id)
    .bind(json!(t))
    .bind(user)
    .bind(automation_id)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?
    .rows_affected();
    if n == 0 {
        return Err(not_found("自动化"));
    }
    Ok(id)
}

/// Webhook 入队的最终闸门。锁自动化行，使「当前仍发布、启用且为 webhook_received」与插入运行
/// 在线性顺序上互斥；调用方之后再锁端点，顺序与发布时同步端点字段一致。
pub(crate) async fn ensure_webhook_open_tx(
    tx: &mut Transaction<'_, Postgres>,
    automation_id: Uuid,
) -> Result<(), AppError> {
    let row: Option<(bool, Option<DateTime<Utc>>, Value)> = sqlx::query_as(
        "SELECT active, published_at, trigger FROM mt_meta.automation \
         WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(automation_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    let Some((active, published_at, raw_trigger)) = row else {
        return Err(not_found("自动化"));
    };
    let trigger: Trigger =
        serde_json::from_value(raw_trigger).map_err(|e| corrupt(automation_id, "trigger ", e))?;
    if !active || published_at.is_none() || trigger.kind() != TriggerType::WebhookReceived {
        return Err(AppError::new(
            ErrorCode::HookClosed,
            "自动化已停用或不再接收入站 Webhook",
        ));
    }
    Ok(())
}

/// 手动跑（合同 §4.5）：要已发布；停用的也能跑。记录类触发器要不要 recordId 这里只看类型，
/// 记录是否在表里由接口层查（那要 data 池）。
pub async fn enqueue_manual(
    meta: &PgPool,
    id: Uuid,
    record_id: Option<Uuid>,
    user: Uuid,
) -> Result<Uuid, AppError> {
    enqueue_manual_with_vars(meta, id, record_id, user, HashMap::new()).await
}

/// 手动跑并带上变量值（{{vars.*}}）；有变量时和文件输入一样存一份运行输入。
pub async fn enqueue_manual_with_vars(
    meta: &PgPool,
    id: Uuid,
    record_id: Option<Uuid>,
    user: Uuid,
    vars: HashMap<String, String>,
) -> Result<Uuid, AppError> {
    let a = get_live(meta, id).await?;
    if a.published_at.is_none() {
        return Err(AppError::new(
            ErrorCode::AutomationNotPublished,
            "还没发布的自动化不能手动跑",
        ));
    }
    let kind = a.trigger.kind();
    if kind == TriggerType::RecordDeleted {
        return Err(invalid("trigger", "删除触发需要真实删除事件"));
    }
    let record_id = match (kind.needs_record(), record_id) {
        (true, None) => return Err(invalid("recordId", "这个触发器要带一条记录")),
        (true, Some(rid)) => Some(rid),
        (false, Some(_)) => return Err(invalid("recordId", "这个触发器不需要带记录")),
        (false, None) => None,
    };
    let mut t = RunTrigger::new(kind);
    t.record_id = record_id;
    t.manual = true;
    // 定时 / 表单触发器手动跑：补上 time / viewId，模板里的 {{trigger.time}} 才有值
    match &a.trigger.config {
        TriggerConfig::Schedule { .. } | TriggerConfig::RelativeDate { .. } => {
            t.time = Some(time::now_ms())
        }
        TriggerConfig::FormSubmitted { view_id, .. } => t.view_id = Some(*view_id),
        _ => {}
    }
    let mut tx = meta.begin().await.map_err(db_error)?;
    let run = enqueue_tx(&mut tx, id, &t, Some(user)).await?;
    if !vars.is_empty() {
        sqlx::query("INSERT INTO mt_meta.automation_run_input(run_id,payload) VALUES($1,$2)")
            .bind(run)
            .bind(json!({"vars": vars}))
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(run)
}

/// 按钮点击：同人、同记录、同字段 1 秒内已经有排队 / 执行中的运行就不再排（合同 §5）。返回 (runId, 是否合并)。
pub async fn enqueue_button(
    meta: &PgPool,
    id: Uuid,
    record_id: Uuid,
    field_id: Uuid,
    user: Uuid,
) -> Result<(Uuid, bool), AppError> {
    let a = get_live(meta, id).await?;
    if a.published_at.is_none() {
        return Err(AppError::new(
            ErrorCode::AutomationNotActive,
            "这个按钮绑定的自动化还没发布",
        ));
    }
    if !a.active {
        return Err(AppError::new(
            ErrorCode::AutomationNotActive,
            "这个按钮绑定的自动化已停用",
        ));
    }
    let mut t = RunTrigger::new(TriggerType::ButtonClicked);
    t.record_id = Some(record_id);
    t.field_id = Some(field_id);
    let mut tx = meta.begin().await.map_err(db_error)?;
    let merged: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM mt_meta.automation_run \
         WHERE automation_id = $1 AND status IN ('queued', 'running') AND created_by = $2 \
           AND created_at > now() - interval '1 second' \
           AND trigger->>'recordId' = $3 AND trigger->>'fieldId' = $4 \
         LIMIT 1",
    )
    .bind(id)
    .bind(user)
    .bind(record_id.to_string())
    .bind(field_id.to_string())
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if let Some(existing) = merged {
        return Ok((existing, true));
    }
    let run = enqueue_tx(&mut tx, id, &t, Some(user)).await?;
    tx.commit().await.map_err(db_error)?;
    Ok((run, false))
}

/// 「重新运行」= 用同样的触发上下文再排一次（不从失败的步骤续跑）。
pub async fn rerun(meta: &PgPool, id: Uuid, run_id: Uuid, user: Uuid) -> Result<Uuid, AppError> {
    let run = get_run(meta, id, run_id).await?;
    if run.status == RunStatus::Review {
        return Err(AppError::new(
            ErrorCode::WriteConflict,
            "请在原运行中核对并继续，避免重复写入",
        ));
    }
    let mut t = run.trigger;
    t.manual = true;
    let mut tx = meta.begin().await.map_err(db_error)?;
    let new = enqueue_tx(&mut tx, id, &t, Some(user)).await?;
    sqlx::query(
        "INSERT INTO mt_meta.automation_run_input(run_id,payload)
        SELECT $1,payload FROM mt_meta.automation_run_input WHERE run_id=$2",
    )
    .bind(new)
    .bind(run_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(new)
}

#[derive(Debug, Clone)]
pub struct ExecutionCheckpoint {
    pub definition: Value,
    pub completed: Value,
}

pub async fn execution_checkpoint(
    meta: &PgPool,
    run_id: Uuid,
) -> Result<Option<ExecutionCheckpoint>, AppError> {
    let row = sqlx::query(
        "SELECT definition,completed FROM mt_meta.automation_execution_checkpoint WHERE run_id=$1",
    )
    .bind(run_id)
    .fetch_optional(meta)
    .await
    .map_err(db_error)?
    .map(|row| {
        use sqlx::Row;
        ExecutionCheckpoint {
            definition: row.get("definition"),
            completed: row.get("completed"),
        }
    });
    Ok(row)
}

/// 保存成功节点的输出。definition 不相同表示发布版本已变，禁止把旧输出代入新版本续跑。
pub async fn save_execution_checkpoint(
    meta: &PgPool,
    run_id: Uuid,
    path: &str,
    definition: &Value,
    entry: Value,
) -> Result<(), AppError> {
    let mut completed = serde_json::Map::new();
    completed.insert(path.to_string(), entry);
    let affected = sqlx::query(
        "INSERT INTO mt_meta.automation_execution_checkpoint(run_id,definition,completed) VALUES($1,$2,$3) \
         ON CONFLICT(run_id) DO UPDATE SET completed=mt_meta.automation_execution_checkpoint.completed || EXCLUDED.completed,updated_at=now() \
         WHERE mt_meta.automation_execution_checkpoint.definition=EXCLUDED.definition",
    )
    .bind(run_id)
    .bind(definition)
    .bind(Value::Object(completed))
    .execute(meta)
    .await
    .map_err(db_error)?
    .rows_affected();
    if affected == 1 {
        Ok(())
    } else {
        Err(AppError::new(
            ErrorCode::WriteConflict,
            "自动化已发布了新版本，不能从旧检查点续跑",
        ))
    }
}

/// 同一 run_id 续排失败运行，检查点保留；其他状态不能续跑。
pub async fn resume(
    meta: &PgPool,
    automation_id: Uuid,
    run_id: Uuid,
    user: Uuid,
) -> Result<(), AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM mt_meta.automation_run WHERE id=$1 AND automation_id=$2 FOR UPDATE",
    )
    .bind(run_id)
    .bind(automation_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let Some(status) = status else {
        return Err(not_found("运行不存在"));
    };
    if status != "failed" {
        return Err(AppError::new(
            ErrorCode::WriteConflict,
            "只有失败的运行可以续跑",
        ));
    }
    let has_checkpoint: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM mt_meta.automation_execution_checkpoint WHERE run_id=$1)",
    )
    .bind(run_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    if !has_checkpoint {
        return Err(AppError::new(
            ErrorCode::WriteConflict,
            "这个运行没有可恢复的步骤检查点",
        ));
    }
    sqlx::query(
        "UPDATE mt_meta.automation_run SET status='queued',steps='[]'::jsonb,error=NULL,finished_at=NULL,created_by=$2,trigger=jsonb_set(trigger,'{manual}','true'::jsonb) WHERE id=$1",
    )
    .bind(run_id)
    .bind(user)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)
}

/// 认领到点了的排队项：同一自动化一次只拿一条（串行），不同自动化并行。
pub struct ClaimedRun {
    pub id: Uuid,
    /// 执行版本。核对后取原运行的快照，其他运行取线上版本。
    pub automation: Automation,
    pub trigger: RunTrigger,
    /// 手动运行者或自动化创建者。
    pub created_by: Option<Uuid>,
}

pub async fn claim_due(meta: &PgPool, limit: i64) -> Result<Vec<ClaimedRun>, AppError> {
    settle_orphans(meta).await?;
    let mut tx = meta.begin().await.map_err(db_error)?;
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT r.id, r.automation_id FROM mt_meta.automation_run r \
         JOIN mt_meta.automation a ON a.id = r.automation_id \
         WHERE r.status = 'queued' AND r.created_at <= now() \
           AND a.deleted_at IS NULL AND a.published_at IS NOT NULL \
           AND (a.active OR (r.trigger->>'manual') = 'true') \
           AND NOT EXISTS (SELECT 1 FROM mt_meta.automation_run x \
                           WHERE x.automation_id = r.automation_id AND x.status = 'running') \
         ORDER BY r.created_at, r.id \
         LIMIT $1 FOR UPDATE OF a, r SKIP LOCKED",
    )
    .bind(limit)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let mut seen = HashSet::new();
    let (picked, automation_ids): (Vec<Uuid>, Vec<Uuid>) = rows
        .into_iter()
        .filter(|(_, aid)| seen.insert(*aid))
        .unzip();
    if picked.is_empty() {
        return Ok(Vec::new());
    }
    let autos: Vec<Row> = sqlx::query_as(&format!(
        "SELECT {AUTO_COLS}, NULL::timestamptz AS last_run_at, NULL::text AS last_run_status, \
         a.created_at, a.updated_at FROM mt_meta.automation a WHERE a.id = ANY($1)"
    ))
    .bind(&automation_ids)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let mut live: HashMap<Uuid, Automation> = autos
        .into_iter()
        .map(|r| r.into_auto(true).map(|a| (a.id, a)))
        .collect::<Result<_, _>>()?;
    // 一次认领中每个自动化只有一个运行。只读已确认的定义，避免把整份预览拉回两次。
    let contexts: Vec<(Uuid, Option<Uuid>, Option<Value>)> = sqlx::query_as(
        "SELECT a.id, a.created_by, i.checkpoint->'definition'
         FROM mt_meta.automation_run r JOIN mt_meta.automation a ON a.id=r.automation_id
         LEFT JOIN mt_meta.automation_run_input i ON i.run_id=r.id AND i.checkpoint->>'approved'='true'
         WHERE r.id=ANY($1)",
    )
    .bind(&picked)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let mut owners = HashMap::new();
    for (id, owner, definition) in contexts {
        owners.insert(id, owner);
        if let (Some(auto), Some(definition)) = (live.get_mut(&id), definition)
            && let Err(error) = restore_flow_definition(auto, &definition)
        {
            // worker 会拒绝不匹配的检查点，单条损坏不阻塞同批其他运行。
            tracing::warn!(automation = %id, %error, "无法还原导入运行版本");
        }
    }
    // 按执行器将拿到的版本冻结阈值，后续的草稿或重新发布不影响正在执行的运行。
    let thresholds: Vec<i32> = automation_ids
        .iter()
        .map(|aid| RunTiming::for_steps(&live[aid].steps).stale_after_secs)
        .collect();
    let runs: Vec<RunRow> = sqlx::query_as(&format!(
        // 获取自动化行锁后用新快照复核，避免首条 SELECT 开始后别的事务刚好提交。
        "UPDATE mt_meta.automation_run r SET status = 'running', started_at = clock_timestamp(), \
           stale_after_secs = picked.threshold \
         FROM unnest($1::uuid[], $2::int[]) AS picked(run_id, threshold) \
         WHERE r.id = picked.run_id AND NOT EXISTS (SELECT 1 FROM mt_meta.automation_run other \
           WHERE other.automation_id = r.automation_id AND other.status = 'running') RETURNING {RUN_COLS}"
    ))
    .bind(&picked)
    .bind(&thresholds)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    let mut out = Vec::with_capacity(runs.len());
    for r in runs {
        let created_by = r
            .created_by
            .or_else(|| owners.get(&r.automation_id).copied().flatten());
        let run = r.into_run()?;
        let Some(automation) = live.get(&run.automation_id) else {
            return Err(AppError::internal(format!(
                "运行 {} 的自动化读不回来",
                run.id
            )));
        };
        out.push(ClaimedRun {
            id: run.id,
            automation: automation.clone(),
            trigger: run.trigger,
            created_by,
        });
    }
    Ok(out)
}

/// 把不会再跑的排队项记成失败；把执行方失联的 running 也收掉（否则那条自动化会被一直卡住）。
async fn settle_orphans(meta: &PgPool) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE mt_meta.automation_run r \
         SET status = 'failed', started_at = now(), finished_at = now(), \
             error = jsonb_build_object('step', '', 'message', '自动化已停用、取消发布或删除，这次没有跑') \
         WHERE r.status = 'queued' \
           AND NOT EXISTS (SELECT 1 FROM mt_meta.automation a \
                           WHERE a.id = r.automation_id AND a.deleted_at IS NULL \
                             AND a.published_at IS NOT NULL \
                             AND (a.active OR (r.trigger->>'manual') = 'true'))",
    )
    .execute(meta)
    .await
    .map_err(db_error)?;
    // 已保存写入检查点的运行可借助逐行幂等标记恢复。
    sqlx::query(
        "WITH recovered AS (
          UPDATE mt_meta.automation_run r SET status='queued',started_at=NULL,finished_at=NULL
          FROM mt_meta.automation_run_input i
          WHERE i.run_id=r.id AND r.status='running'
            AND r.started_at < now()-make_interval(secs => COALESCE(r.stale_after_secs, $1)::float8)
            AND i.checkpoint->>'approved'='true'
            AND COALESCE((i.checkpoint->>'recoveries')::integer,0)<2
          RETURNING r.id
        )
        UPDATE mt_meta.automation_run_input i SET checkpoint=jsonb_set(i.checkpoint,'{recoveries}',
          to_jsonb(COALESCE((i.checkpoint->>'recoveries')::integer,0)+1))
        FROM recovered r WHERE i.run_id=r.id",
    )
    .bind(RunTiming::DATA.stale_after_secs)
    .execute(meta)
    .await
    .map_err(db_error)?;
    // 升级前认领的运行没有版本快照，宁可按最长时限回收，也不误伤仍在执行的数据流程。
    sqlx::query(
        "UPDATE mt_meta.automation_run r \
         SET status = 'failed', finished_at = now(), \
             error = jsonb_build_object('step', '', 'message', '执行方失联，运行超时中止') \
         WHERE status = 'running' \
           AND started_at < now()-make_interval(secs => COALESCE(r.stale_after_secs, $1)::float8)",
    )
    .bind(RunTiming::DATA.stale_after_secs)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// 执行完写回：状态、每一步的结果、错误。steps 里只有状态 / 耗时 / 错误（日志不存值）。
pub async fn finish(
    meta: &PgPool,
    id: Uuid,
    status: RunStatus,
    steps: &[StepResult],
    error: Option<&RunError>,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE mt_meta.automation_run \
         SET status = $2, steps = $3, error = $4, finished_at = CASE WHEN $2 = 'review' THEN NULL ELSE now() END \
         WHERE id = $1 AND status = 'running'",
    )
    .bind(id)
    .bind(status.as_str())
    .bind(json!(steps))
    .bind(error.map(|e| json!(e)).unwrap_or(Value::Null))
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(())
}

pub struct RunQuery {
    pub limit: i64,
    pub cursor: Option<Cursor>,
    pub status: Option<RunStatus>,
}

/// 某条自动化的运行日志，新的在前。automation_id 不存在 → 404。
pub async fn list_runs(
    meta: &PgPool,
    automation_id: Uuid,
    q: &RunQuery,
) -> Result<(Vec<Run>, Option<String>), AppError> {
    get(meta, automation_id).await?;
    let sql = format!(
        "SELECT {RUN_COLS} FROM mt_meta.automation_run \
         WHERE automation_id = $1 \
           AND ($2::text IS NULL OR status = $2) \
           AND ($3::timestamptz IS NULL OR (created_at, id) < ($3, $4::uuid)) \
         ORDER BY created_at DESC, id DESC LIMIT $5"
    );
    let rows: Vec<RunRow> = sqlx::query_as(&sql)
        .bind(automation_id)
        .bind(q.status.as_ref().map(|s| s.as_str()))
        .bind(q.cursor.as_ref().map(|c| c.at))
        .bind(q.cursor.as_ref().map(|c| c.id))
        .bind(q.limit + 1)
        .fetch_all(meta)
        .await
        .map_err(db_error)?;
    let more = rows.len() as i64 > q.limit;
    let rows = if more {
        rows.into_iter().take(q.limit as usize).collect()
    } else {
        rows
    };
    let next = rows.last().filter(|_| more).map(|r| {
        Cursor {
            at: r.created_at,
            id: r.id,
        }
        .encode()
    });
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(r.into_run()?);
    }
    Ok((out, next))
}

/// 一条运行日志；不属于这条自动化 → 404。
pub async fn get_run(meta: &PgPool, automation_id: Uuid, run_id: Uuid) -> Result<Run, AppError> {
    sqlx::query_as::<_, RunRow>(&format!(
        "SELECT {RUN_COLS} FROM mt_meta.automation_run WHERE id = $1 AND automation_id = $2"
    ))
    .bind(run_id)
    .bind(automation_id)
    .fetch_optional(meta)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("运行"))?
    .into_run()
}

// ───────────── 事件扇出（drain 里调用） ─────────────

/// 事件 → 候选运行（便宜的条件在 SQL 函数里判）。
pub async fn fan_out_tx(
    tx: &mut Transaction<'_, Postgres>,
    event_ids: &[Uuid],
) -> Result<usize, AppError> {
    let n: i32 = sqlx::query_scalar("SELECT mt_meta.fan_out_automations($1::uuid[])")
        .bind(event_ids)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
    // 保存事件发生时的前后值，避免执行时记录已经再次改变。
    sqlx::query("INSERT INTO mt_meta.automation_run_input(run_id,payload)
        SELECT r.id,jsonb_build_object('before',e.before,'after',e.after,'changedFieldIds',e.changed_field_ids)
        FROM mt_meta.automation_run r
        JOIN mt_meta.automation a ON a.id=r.automation_id
        JOIN mt_meta.change_event e ON e.id=ANY($1) AND e.table_id=a.table_id
          AND e.id::text=r.trigger->>'eventId'
        WHERE r.status='queued' AND COALESCE((r.trigger->>'manual')::boolean,false)=false
        ON CONFLICT(run_id) DO NOTHING")
        .bind(event_ids).execute(&mut **tx).await.map_err(db_error)?;
    Ok(n.max(0) as usize)
}

/// 候选运行里带 condition 的，按事件的 after / before 求一次，不满足的删掉。
/// 靠「同一条自动化、同一条记录、created_at = 事件时间」把刚排的运行对回这批事件。
pub async fn prune_unmatched_tx(
    tx: &mut Transaction<'_, Postgres>,
    event_ids: &[Uuid],
    tz: Tz,
) -> Result<usize, AppError> {
    // e.before 在「新建」事件上是 NULL：按 Option 接，缺了就当作没有旧记录（条件对它不成立）
    let rows: Vec<(Uuid, Uuid, Value, Value, Option<Value>)> = sqlx::query_as(
        "SELECT r.id, a.table_id, a.trigger, COALESCE(e.after, 'null'::jsonb), e.before \
         FROM mt_meta.automation_run r \
         JOIN mt_meta.automation a ON a.id = r.automation_id \
         JOIN mt_meta.change_event e ON e.id = ANY($1) AND e.table_id = a.table_id \
              AND e.id::text = r.trigger->>'eventId' \
         WHERE r.status = 'queued' AND COALESCE((r.trigger->>'manual')::boolean, false) = false \
           AND jsonb_typeof(a.trigger->'config'->'condition') = 'object'",
    )
    .bind(event_ids)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    let ctx = QueryCtx {
        now: time::now_ms(),
        tz,
    };
    let mut schemas: HashMap<Uuid, TableSchema> = HashMap::new();
    let mut removed = 0usize;
    for (run_id, table_id, cfg, after, before) in rows {
        let before = before.unwrap_or(Value::Null);
        let Ok(trigger) = serde_json::from_value::<Trigger>(cfg) else {
            continue;
        };
        let Some(cond) = trigger.condition() else {
            continue;
        };
        let schema = match schemas.get(&table_id) {
            Some(s) => s,
            None => {
                let s = crate::tables::load_schema_tx(tx, table_id).await?;
                schemas.insert(table_id, s);
                schemas.get(&table_id).expect("刚放进去")
            }
        };
        let snapshot = if trigger.kind() == TriggerType::RecordDeleted {
            &before
        } else {
            &after
        };
        let keep = condition_holds(tx, cond, schema, snapshot, &ctx).await?
            && !(trigger.uses_before() && condition_holds(tx, cond, schema, &before, &ctx).await?);
        if !keep {
            sqlx::query("DELETE FROM mt_meta.automation_run WHERE id = $1 AND status = 'queued'")
                .bind(run_id)
                .execute(&mut **tx)
                .await
                .map_err(db_error)?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// 把一条记录的 data 当成临时表，套上筛选条件：SELECT (<条件>) FROM (SELECT $n::jsonb AS data) r
async fn condition_holds(
    tx: &mut Transaction<'_, Postgres>,
    cond: &mt_core::query::FilterGroup,
    schema: &TableSchema,
    data: &Value,
    ctx: &QueryCtx,
) -> Result<bool, AppError> {
    // change_event 的 after / before 是对外形状的记录（data 以字段 id 为键，时间在 createdAt / updatedAt）；
    // 筛选条件按存储形状写（列 = 字段 key、r.created_at / r.updated_at），这里换一次键再套
    let Some(rec) = data.as_object() else {
        return Ok(false);
    };
    let Some(fields) = rec.get("data").and_then(Value::as_object) else {
        return Ok(false);
    };
    let mut keyed = serde_json::Map::new();
    for f in &schema.fields {
        if let Some(v) = fields.get(&f.id.to_string()) {
            keyed.insert(f.key.clone(), v.clone());
        }
    }
    let ts = |k: &str| {
        rec.get(k)
            .and_then(Value::as_str)
            .and_then(mt_core::time::parse)
    };
    let mut q = SelectSql::default();
    let mut filter_sql = String::new();
    compile_filter(schema, cond, ctx, &mut q, &mut filter_sql)?;
    let n = q.params.len() + 1;
    let sql = format!(
        "SELECT ({filter_sql}) FROM (SELECT ${n}::jsonb AS data, \
         ${}::timestamptz AS created_at, ${}::timestamptz AS updated_at) r",
        n + 1,
        n + 2
    );
    let mut cmd = sqlx::query_scalar::<_, Option<bool>>(&sql);
    for p in &q.params {
        cmd = match p {
            Param::Text(s) => cmd.bind(s),
            Param::TextArr(a) => cmd.bind(a),
            Param::Bool(b) => cmd.bind(b),
        };
    }
    let holds: Option<bool> = cmd
        .bind(Value::Object(keyed))
        .bind(ts("createdAt"))
        .bind(ts("updatedAt"))
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(holds.unwrap_or(false))
}

// ───────────── 节拍（worker 每分钟调） ─────────────

/// 相对日期触发器到点了：worker 按这个日期去扫记录（每条记录一次运行，automation_fired 去重）。
pub struct DueRelative {
    pub automation_id: Uuid,
    /// 到点的那一天（服务端时区）
    pub date: NaiveDate,
    pub at: DateTime<Utc>,
}

/// 到点的定时 / 相对日期自动化：先在同一个事务里把 next_run_at 推到下一拍，再排队——
/// 推完就崩最多丢一拍，不会重复触发。宕机期间错过的节拍只补最近的一拍。
/// 定时类直接排一条运行；相对日期交给 worker 去扫记录（见 DueRelative）。
pub async fn enqueue_due(
    meta: &PgPool,
    now: DateTime<Utc>,
    tz: Tz,
    limit: i64,
) -> Result<(usize, Vec<DueRelative>), AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let rows: Vec<(Uuid, Value, DateTime<Utc>)> = sqlx::query_as(
        "SELECT a.id, a.trigger, a.next_run_at FROM mt_meta.automation a \
         WHERE a.deleted_at IS NULL AND a.active AND a.published_at IS NOT NULL \
           AND a.next_run_at IS NOT NULL AND a.next_run_at <= $1 \
         ORDER BY a.next_run_at LIMIT $2 FOR UPDATE SKIP LOCKED",
    )
    .bind(now)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let mut scheduled = 0usize;
    let mut relative = Vec::new();
    for (id, cfg, due) in rows {
        let Ok(trigger) = serde_json::from_value::<Trigger>(cfg) else {
            tracing::warn!(automation = %id, "trigger 读不回来，跳过节拍");
            continue;
        };
        let Some(next) = trigger.next_run(now, tz) else {
            continue;
        };
        sqlx::query("UPDATE mt_meta.automation SET next_run_at = $2 WHERE id = $1")
            .bind(id)
            .bind(next)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        // 日志里的时间只到毫秒：先截到毫秒，存进去的读回来才一样
        let due =
            due - chrono::Duration::microseconds(i64::from(due.timestamp_subsec_micros() % 1000));
        match &trigger.config {
            TriggerConfig::RelativeDate { .. } => relative.push(DueRelative {
                automation_id: id,
                date: due.with_timezone(&tz).date_naive(),
                at: due,
            }),
            _ => {
                let mut t = RunTrigger::new(trigger.kind());
                t.time = Some(due);
                enqueue_tx(&mut tx, id, &t, None).await?;
                scheduled += 1;
            }
        }
    }
    tx.commit().await.map_err(db_error)?;
    Ok((scheduled, relative))
}

/// 相对日期提醒：这条记录在这一天已经提醒过就不再排（合同 §4.1）。返回 false = 重复。
pub async fn mark_fired(
    meta: &PgPool,
    automation_id: Uuid,
    record_id: Uuid,
    fire_key: &str,
) -> Result<bool, AppError> {
    let n = sqlx::query(
        "INSERT INTO mt_meta.automation_fired (automation_id, record_id, fire_key) VALUES ($1, $2, $3) \
         ON CONFLICT DO NOTHING",
    )
    .bind(automation_id)
    .bind(record_id)
    .bind(fire_key)
    .execute(meta)
    .await
    .map_err(db_error)?
    .rows_affected();
    Ok(n == 1)
}

/// 相对日期提醒到点：这条记录这一天提醒过就不再排（合同 §4.1）。去重与排队在同一个事务里。
/// 返回 None = 已经提醒过，或自动化已删除。
pub async fn enqueue_relative(
    meta: &PgPool,
    automation_id: Uuid,
    record_id: Uuid,
    field_id: Uuid,
    date: NaiveDate,
    at: DateTime<Utc>,
) -> Result<Option<Uuid>, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let fresh = sqlx::query(
        "INSERT INTO mt_meta.automation_fired (automation_id, record_id, fire_key) VALUES ($1, $2, $3) \
         ON CONFLICT DO NOTHING",
    )
    .bind(automation_id)
    .bind(record_id)
    .bind(date.to_string())
    .execute(&mut *tx)
    .await
    .map_err(db_error)?
    .rows_affected();
    if fresh != 1 {
        return Ok(None);
    }
    let mut t = RunTrigger::new(TriggerType::RelativeDate);
    t.record_id = Some(record_id);
    t.field_id = Some(field_id);
    t.time = Some(at);
    t.date = Some(date);
    match enqueue_tx(&mut tx, automation_id, &t, None).await {
        Ok(run) => {
            tx.commit().await.map_err(db_error)?;
            Ok(Some(run))
        }
        // 自动化在这之间被删了：队没排上，去重键留着也无妨
        Err(e) if e.code == ErrorCode::ResourceNotFound => Ok(None),
        Err(e) => Err(e),
    }
}
/// 相对日期提醒要扫的记录：field_id 落在 date 这一天（服务端时区）的活记录，按 (created_at, id) 分页。
/// 字段已删除 → 空页（发布后字段被删，提醒只能作废）。
pub async fn records_on_date(
    data: &PgPool,
    schema: &TableSchema,
    field_id: Uuid,
    date: NaiveDate,
    tz: Tz,
    cursor: Option<Cursor>,
    limit: i64,
) -> Result<(Vec<Uuid>, Option<Cursor>), AppError> {
    let Some(f) = schema.get(field_id) else {
        return Ok((Vec::new(), None));
    };
    // 与日历视图同一个口径：日期字段取前 10 位，日期时间按服务端时区换算
    let sql = match f.ty {
        FieldType::Date => format!(
            "SELECT r.id, r.created_at FROM mt_data.record r \
             WHERE r.table_id = $1 AND r.deleted_at IS NULL \
               AND NULLIF(substr(r.data->>'{}', 1, 10), '') = $2 \
               AND ($3::timestamptz IS NULL OR r.created_at > $3 OR (r.created_at = $3 AND r.id > $4)) \
             ORDER BY r.created_at, r.id LIMIT $5",
            f.key
        ),
        _ => format!(
            "SELECT r.id, r.created_at FROM mt_data.record r \
             WHERE r.table_id = $1 AND r.deleted_at IS NULL \
               AND to_char((NULLIF(r.data->>'{}', ''))::timestamptz AT TIME ZONE $6, 'YYYY-MM-DD') = $2 \
               AND ($3::timestamptz IS NULL OR r.created_at > $3 OR (r.created_at = $3 AND r.id > $4)) \
             ORDER BY r.created_at, r.id LIMIT $5",
            f.key
        ),
    };
    let mut cmd = sqlx::query_as::<_, (Uuid, DateTime<Utc>)>(&sql)
        .bind(schema.table_id)
        .bind(date.to_string())
        .bind(cursor.as_ref().map(|c| c.at))
        .bind(cursor.map(|c| c.id))
        .bind(limit);
    if f.ty != FieldType::Date {
        cmd = cmd.bind(tz.name());
    }
    let rows = cmd.fetch_all(data).await.map_err(db_error)?;
    let next = match (rows.len() as i64 >= limit, rows.last()) {
        (true, Some((id, at))) => Some(Cursor { at: *at, id: *id }),
        _ => None,
    };
    Ok((rows.into_iter().map(|(id, _)| id).collect(), next))
}
/// 过期的运行日志与去重键（MT_RUN_RETENTION_DAYS）。
pub async fn prune(meta: &PgPool, before: DateTime<Utc>) -> Result<(u64, u64), AppError> {
    let runs = sqlx::query(
        "WITH expired AS (
           SELECT id FROM mt_meta.automation_run WHERE created_at < $1 AND status IN ('success','failed','review')
           LIMIT $2 FOR UPDATE SKIP LOCKED
         ), removed_ledger AS (
           DELETE FROM mt_data.import_plan_applied a USING expired e WHERE a.run_id=e.id RETURNING a.run_id
         )
         DELETE FROM mt_meta.automation_run r USING expired e WHERE r.id=e.id",
    )
    .bind(before)
    .bind(PRUNE_BATCH)
    .execute(meta)
    .await
    .map_err(db_error)?
    .rows_affected();
    let fired = sqlx::query(
        "DELETE FROM mt_meta.automation_fired WHERE (automation_id, record_id, fire_key) IN \
         (SELECT automation_id, record_id, fire_key FROM mt_meta.automation_fired \
          WHERE created_at < $1 LIMIT $2)",
    )
    .bind(before)
    .bind(PRUNE_BATCH)
    .execute(meta)
    .await
    .map_err(db_error)?
    .rows_affected();
    Ok((runs, fired))
}

/// 文件输入在排队时保存快照，重跑不依赖临时上传文件。
pub async fn enqueue_file(
    meta: &PgPool,
    id: Uuid,
    user: Uuid,
    upload: Uuid,
    payload: Value,
) -> Result<Uuid, AppError> {
    let a = get_live(meta, id).await?;
    if a.published_at.is_none() || a.trigger.kind() != TriggerType::FileUploaded {
        return Err(invalid("trigger", "请先发布文件上传触发器"));
    }
    let mut t = RunTrigger::new(TriggerType::FileUploaded);
    t.manual = true;
    let mut tx = meta.begin().await.map_err(db_error)?;
    crate::imports::consume_source_tx(&mut tx, upload, a.base_id, user).await?;
    let run = enqueue_tx(&mut tx, id, &t, Some(user)).await?;
    sqlx::query("INSERT INTO mt_meta.automation_run_input(run_id,payload) VALUES($1,$2)")
        .bind(run)
        .bind(payload)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(run)
}

pub async fn flow_input(meta: &PgPool, run: Uuid) -> Result<(Value, Option<Value>), AppError> {
    let row: Option<(Value, Option<Value>)> = sqlx::query_as(
        "SELECT payload,checkpoint FROM mt_meta.automation_run_input WHERE run_id=$1",
    )
    .bind(run)
    .fetch_optional(meta)
    .await
    .map_err(db_error)?;
    Ok(row.unwrap_or((json!({}), None)))
}

pub async fn flow_checkpoint(meta: &PgPool, run: Uuid, state: Value) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO mt_meta.automation_run_input(run_id,checkpoint) VALUES($1,$2)
        ON CONFLICT(run_id) DO UPDATE SET checkpoint=EXCLUDED.checkpoint",
    )
    .bind(run)
    .bind(state)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// 确认后继续同一次运行，保留已计算的节点输出和预览。
pub async fn approve_flow(meta: &PgPool, automation: Uuid, run: Uuid) -> Result<(), AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let n = sqlx::query(
        "UPDATE mt_meta.automation_run SET status='queued', started_at=NULL, finished_at=NULL
        WHERE id=$1 AND automation_id=$2 AND status='review'
          AND EXISTS (SELECT 1 FROM mt_meta.automation_run_input i WHERE i.run_id=$1
            AND i.checkpoint IS NOT NULL AND NOT EXISTS
            (SELECT 1 FROM jsonb_array_elements(i.checkpoint->'rows') r WHERE r->>'status'='review'))",
    )
    .bind(run)
    .bind(automation)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?
    .rows_affected();
    if n != 1 {
        return Err(AppError::new(ErrorCode::WriteConflict, "运行状态已变化"));
    }
    sqlx::query("UPDATE mt_meta.automation_run_input SET checkpoint=jsonb_set(checkpoint,'{approved}','true'::jsonb)
        WHERE run_id=$1 AND checkpoint IS NOT NULL")
        .bind(run).execute(&mut *tx).await.map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(())
}

/// 在待确认状态下跳过一行。先锁运行，和确认操作保持一致的锁顺序。
pub async fn skip_flow_row(
    meta: &PgPool,
    automation: Uuid,
    run: Uuid,
    number: usize,
) -> Result<(), AppError> {
    skip_flow_rows(meta, automation, run, &[number])
        .await?
        .then_some(())
        .ok_or_else(|| AppError::new(ErrorCode::WriteConflict, "该行无法跳过"))
}

/// 一次跳过多行（核对页批量跳过）。只要有一行改动了就提交；返回是否有改动。
/// 本来就是跳过状态、或行号越界的行不动，也不算错。
/// 跳之前把原来的 status / action / reason 存进这一行的 restore，撤销跳过时原样放回去。
pub async fn skip_flow_rows(
    meta: &PgPool,
    automation: Uuid,
    run: Uuid,
    numbers: &[usize],
) -> Result<bool, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM mt_meta.automation_run WHERE id=$1 AND automation_id=$2 FOR UPDATE",
    )
    .bind(run)
    .bind(automation)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if status.as_deref() != Some("review") {
        return Err(AppError::new(ErrorCode::WriteConflict, "运行状态已变化"));
    }
    let mut changed = 0usize;
    for number in numbers.iter().filter(|n| **n > 0) {
        let idx = (number - 1).to_string();
        let n = sqlx::query(
            "UPDATE mt_meta.automation_run_input
             SET checkpoint=jsonb_set(jsonb_set(jsonb_set(jsonb_set(checkpoint,
                     ARRAY['rows',$2,'restore'],
                     jsonb_strip_nulls(jsonb_build_object(
                         'status', checkpoint->'rows'->$2::integer->'status',
                         'action', checkpoint->'rows'->$2::integer->'action',
                         'reason', checkpoint->'rows'->$2::integer->'reason'))),
                 ARRAY['rows',$2,'status'], '\"skip\"'::jsonb),
                 ARRAY['rows',$2,'action'], '\"skip\"'::jsonb),
                 ARRAY['rows',$2,'reason'], '\"手动跳过\"'::jsonb)
             WHERE run_id=$1 AND checkpoint->'rows'->$2::integer->>'status' IN ('ready','review')",
        )
        .bind(run)
        .bind(&idx)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?
        .rows_affected();
        changed += n as usize;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(changed > 0)
}

/// 撤销手动跳过：把 restore 里的 status / action / reason 放回去，再去掉 restore。
/// 只对手动跳过的行有效（restore 存在）；按策略跳过的行没有 restore，返回 false。
pub async fn unskip_flow_row(
    meta: &PgPool,
    automation: Uuid,
    run: Uuid,
    number: usize,
) -> Result<bool, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM mt_meta.automation_run WHERE id=$1 AND automation_id=$2 FOR UPDATE",
    )
    .bind(run)
    .bind(automation)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if status.as_deref() != Some("review") || number == 0 {
        return Err(AppError::new(ErrorCode::WriteConflict, "运行状态已变化"));
    }
    let idx = (number - 1).to_string();
    // restore 里 reason 可能没有（待写入的行没原因）；jsonb_set 遇到 NULL 会把整个值变成 NULL，所以补 'null'::jsonb
    let n = sqlx::query(
        "UPDATE mt_meta.automation_run_input
         SET checkpoint=jsonb_set(jsonb_set(jsonb_set(checkpoint #- ARRAY['rows',$2,'restore'],
                 ARRAY['rows',$2,'status'], checkpoint->'rows'->$2::integer->'restore'->'status'),
                 ARRAY['rows',$2,'action'], checkpoint->'rows'->$2::integer->'restore'->'action'),
                 ARRAY['rows',$2,'reason'], COALESCE(checkpoint->'rows'->$2::integer->'restore'->'reason', 'null'::jsonb))
         WHERE run_id=$1 AND checkpoint->'rows'->$2::integer->>'status'='skip'
           AND checkpoint->'rows'->$2::integer->'restore' IS NOT NULL",
    )
    .bind(run)
    .bind(&idx)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?
    .rows_affected();
    tx.commit().await.map_err(db_error)?;
    Ok(n == 1)
}

/// 只接受基于当前预览计算出的行，避免覆盖同时发生的确认或编辑。
pub async fn replace_flow_row(
    meta: &PgPool,
    automation: Uuid,
    run: Uuid,
    number: usize,
    previous: Value,
    row: Value,
) -> Result<(), AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM mt_meta.automation_run WHERE id=$1 AND automation_id=$2 FOR UPDATE",
    )
    .bind(run)
    .bind(automation)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if status.as_deref() != Some("review") || number == 0 {
        return Err(AppError::new(ErrorCode::WriteConflict, "运行状态已变化"));
    }
    let n = sqlx::query(
        "UPDATE mt_meta.automation_run_input SET checkpoint=jsonb_set(checkpoint,ARRAY['rows',$2],$3)
         WHERE run_id=$1 AND checkpoint=$4 AND checkpoint->'rows'->$2::integer->>'status' IN ('ready','review')"
    ).bind(run).bind((number-1).to_string()).bind(row).bind(previous)
        .execute(&mut *tx).await.map_err(db_error)?.rows_affected();
    if n != 1 {
        return Err(AppError::new(
            ErrorCode::WriteConflict,
            "预览已变化，请刷新后重试",
        ));
    }
    tx.commit().await.map_err(db_error)?;
    Ok(())
}

/// 一次换掉多行（核对页批量设值）。和 replace_flow_row 一样只接受基于当前预览算出的行，
/// 但整批一条语句落库：要么都进去，要么报「预览已变化」。rows 里是 (行号, 新的行)。
pub async fn replace_flow_rows(
    meta: &PgPool,
    automation: Uuid,
    run: Uuid,
    previous: Value,
    rows: &[(usize, Value)],
) -> Result<(), AppError> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut tx = meta.begin().await.map_err(db_error)?;
    let status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM mt_meta.automation_run WHERE id=$1 AND automation_id=$2 FOR UPDATE",
    )
    .bind(run)
    .bind(automation)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let mut numbers = std::collections::HashSet::new();
    if status.as_deref() != Some("review")
        || rows.iter().any(|(n, _)| *n == 0 || !numbers.insert(*n))
    {
        return Err(AppError::new(ErrorCode::WriteConflict, "运行状态已变化"));
    }
    let indexes: Vec<i32> = rows.iter().map(|(n, _)| (*n - 1) as i32).collect();
    let values: Vec<Value> = rows.iter().map(|(_, v)| v.clone()).collect();
    let n = sqlx::query(
        "UPDATE mt_meta.automation_run_input
         SET checkpoint=jsonb_set(checkpoint, ARRAY['rows'], (
             SELECT jsonb_agg(COALESCE(u.value, r) ORDER BY ord)
             FROM jsonb_array_elements(checkpoint->'rows') WITH ORDINALITY AS t(r, ord)
             LEFT JOIN unnest($3::int[], $4::jsonb[]) AS u(idx, value) ON u.idx = ord - 1))
         WHERE run_id=$1 AND checkpoint=$2",
    )
    .bind(run)
    .bind(previous)
    .bind(&indexes)
    .bind(&values)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?
    .rows_affected();
    if n != 1 {
        return Err(AppError::new(
            ErrorCode::WriteConflict,
            "预览已变化，请刷新后重试",
        ));
    }
    tx.commit().await.map_err(db_error)?;
    Ok(())
}
