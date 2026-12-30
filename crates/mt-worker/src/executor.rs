//! 自动化执行（合同 docs/API-M3.md §4.4）：认领排队的运行 → 按顺序执行步骤 → 把结果写回。
//!
//! 节奏由 lib.rs 的 automation_loop 驱动，每一轮 [tick] 做两件事：
//!
//!   1. 每 5 秒看一次到点的节拍：定时类直接排一条运行；相对日期提醒按那一天扫记录，逐条排队；
//!   2. 认领排队的运行（同一个自动化同时只跑一条，不同自动化并行），逐条执行。
//!
//! 执行语义：
//!
//!   - 步骤按顺序跑，前一步的输出能被后面的模板引用；某一步失败，后面的全部记为跳过；
//!   - 以自动化身份写记录（事件的 actor.kind 是 automation，source 带 automationId / runId）：
//!     自动化的写入不会再触发自动化，但照常扇出 Webhook；
//!   - 运行日志只记状态和摘要。数据节点暂停或写入时会保存检查点，供核对和恢复使用；
//!   - 普通流程最多执行 2 分钟，数据流程 1 小时；单个 HTTP 请求最多 10 秒；
//!     失败不自动重跑，「重新运行」是按同样的触发上下文新排一次。

use std::collections::{BTreeMap, HashMap, HashSet, hash_map::Entry};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use chrono::Utc;
use chrono_tz::Tz;
use mt_core::automation::{
    Automation, BranchSource, HttpMethod, MAX_HTTP_RESPONSE_CHARS, NotificationChannel, RunCtx,
    RunError, RunStatus, RunTiming, Step, StepConfig, StepResult, StepStatus, Target, To,
    TriggerConfig, TriggerValues, all_steps,
};
use mt_core::error::{AppError, ErrorCode};
use mt_core::field::{FieldDef, FieldType};
use mt_core::history::ActorKind;
use mt_core::query::{FilterGroup, FilterNode, FilterOp, Maybe, RecordQuery};
use mt_core::record::{Record, TableSchema};
use mt_core::role::Role;
use mt_core::scope::Scope;
use mt_core::settings::ModelPolicy;
use mt_core::settings::NotificationSettings;
use mt_db::automations::{self, ClaimedRun, DueRelative};
use mt_db::capture::WriteCtx;
use mt_db::notifications::NewNotification;
use mt_db::{
    Actor, DEFAULT_ACTOR, DEFAULT_WORKSPACE_ID, Pools, auth, bases, links, records, tables,
};
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

/// 多久看一次到点的节拍（定时、相对日期提醒）。一分钟以内的误差对提醒来说足够了。
pub const TICK_EVERY: Duration = Duration::from_secs(5);
/// 没有排队的运行时的轮询间隔：点「立即运行」后一两秒内要开跑。
pub const RUN_IDLE: Duration = Duration::from_millis(300);
const MAX_ACTIONS_PER_RUN: usize = 500;
/// 相对日期提醒一页扫多少条记录、一轮最多扫多少页（一天两万条以内不丢）。
const PAGE: i64 = 200;
const RELATIVE_PAGES: usize = 100;

/// 跑一轮。due = 这一轮要不要看节拍（调用方按 TICK_EVERY 分频）。
/// 返回 (这一轮新排了多少条运行, 认领执行了多少条运行)。
pub async fn tick(
    pools: &Pools,
    client: &reqwest::Client,
    tz: Tz,
    batch: usize,
    due: bool,
    policy: ModelPolicy,
    notification_settings: NotificationSettings,
) -> Result<(usize, usize), AppError> {
    let mut queued = 0;
    if due {
        let (n, relative) = automations::enqueue_due(&pools.meta, Utc::now(), tz, 200).await?;
        queued += n;
        for d in &relative {
            match fire_relative(pools, d, tz).await {
                Ok(n) => queued += n,
                Err(e) => tracing::error!(
                    automation = %d.automation_id,
                    error = %e,
                    "相对日期提醒扫记录失败"
                ),
            }
        }
    }
    let ran = run_once_with_notifications(pools, client, tz, batch, policy, notification_settings)
        .await?;
    Ok((queued, ran))
}

/// 认领一批排队的运行、并发执行、把结果写回。返回认领了几条。
/// 异常退出的运行由 claim_due 按认领时冻结的失联阈值回收。
pub async fn run_once(
    pools: &Pools,
    client: &reqwest::Client,
    tz: Tz,
    batch: usize,
    policy: ModelPolicy,
) -> Result<usize, AppError> {
    run_once_with_notifications(
        pools,
        client,
        tz,
        batch,
        policy,
        NotificationSettings::default(),
    )
    .await
}

pub async fn run_once_with_notifications(
    pools: &Pools,
    client: &reqwest::Client,
    tz: Tz,
    batch: usize,
    policy: ModelPolicy,
    notification_settings: NotificationSettings,
) -> Result<usize, AppError> {
    let runs = automations::claim_due(&pools.meta, batch as i64).await?;
    let n = runs.len();
    if n == 0 {
        return Ok(0);
    }
    let mut tasks = tokio::task::JoinSet::new();
    for run in runs {
        let run_id = run.id;
        let pools = pools.clone();
        let client = client.clone();
        let notification_settings = notification_settings.clone();
        tasks.spawn(async move {
            let started = std::time::Instant::now();
            let automation_id = run.automation.id;
            let (status, steps, error) =
                execute(&pools, &client, tz, policy, notification_settings, run).await;
            if let Err(e) =
                automations::finish(&pools.meta, run_id, status, &steps, error.as_ref()).await
            {
                tracing::error!(run = %run_id, error = %e, "自动化运行结果写回失败");
            }
            log_run_finished(
                &pools,
                run_id,
                automation_id,
                status,
                &steps,
                error.as_ref(),
                started.elapsed(),
            )
            .await;
        });
    }
    while let Some(joined) = tasks.join_next().await {
        if let Err(e) = joined {
            tracing::error!(error = %e, "自动化运行任务异常退出");
        }
    }
    Ok(n)
}

/// 一条运行结束记一行 info（方案 §4.2 e）：状态、总耗时、每步 status / ms，
/// 再从 llm_call 把这次运行的模型调用汇总出来（次数、失败数、p50、token）。
/// 单次模型调用只有 debug，日常排障看这一行就够。
async fn log_run_finished(
    pools: &Pools,
    run_id: Uuid,
    automation_id: Uuid,
    status: RunStatus,
    steps: &[StepResult],
    error: Option<&RunError>,
    elapsed: Duration,
) {
    let step_ms: u64 = steps.iter().map(|s| s.ms).sum();
    let steps_text = steps
        .iter()
        .map(|s| {
            format!(
                "{}:{} {}ms",
                s.name.as_deref().unwrap_or(&s.key),
                s.status.as_str(),
                s.ms
            )
        })
        .collect::<Vec<_>>()
        .join(" | ");
    let (llm_calls, llm_failed, llm_p50_ms, llm_prompt_tokens, llm_completion_tokens) =
        match mt_db::llm_calls::list_for_run(&pools.meta, run_id).await {
            Ok(calls) => {
                let mut latency: Vec<i32> = calls.iter().map(|c| c.latency_ms).collect();
                latency.sort_unstable();
                let p50 = latency.get(latency.len() / 2).copied().unwrap_or(0);
                (
                    calls.len(),
                    calls.iter().filter(|c| c.status != "success").count(),
                    p50,
                    calls.iter().filter_map(|c| c.prompt_tokens).sum::<i32>(),
                    calls
                        .iter()
                        .filter_map(|c| c.completion_tokens)
                        .sum::<i32>(),
                )
            }
            Err(e) => {
                tracing::warn!(run = %run_id, error = %e, "这次运行的模型调用汇总读不到");
                (0, 0, 0, 0, 0)
            }
        };
    tracing::info!(
        run = %run_id,
        automation = %automation_id,
        status = status.as_str(),
        ms = elapsed.as_millis() as u64,
        steps = %steps_text,
        step_ms,
        llm_calls,
        llm_failed,
        llm_p50_ms,
        llm_prompt_tokens,
        llm_completion_tokens,
        error = error.map(|e| e.message.as_str()),
        "automation run finished"
    );
}

/// 跑一条运行：备好模板要用的上下文 → 逐步执行 → 汇总成 (状态, 每步结果, 错误)。
async fn execute(
    pools: &Pools,
    client: &reqwest::Client,
    tz: Tz,
    policy: ModelPolicy,
    notification_settings: NotificationSettings,
    run: ClaimedRun,
) -> (RunStatus, Vec<StepResult>, Option<RunError>) {
    let a = &run.automation;
    if let Some(user) = run.created_by
        && let Err(error) = mt_db::permissions::check_executor(&pools.meta, a.base_id, user).await
    {
        return (
            RunStatus::Failed,
            a.steps.iter().map(skipped).collect(),
            Some(RunError {
                step: String::new(),
                step_name: None,
                message: error.message,
            }),
        );
    }
    let deadline = tokio::time::Instant::now()
        + Duration::from_secs(RunTiming::for_steps(&a.steps).timeout_secs);
    let (mut input, checkpoint) = match automations::flow_input(&pools.meta, run.id).await {
        Ok(v) => v,
        Err(e) => {
            return (
                RunStatus::Failed,
                a.steps.iter().map(skipped).collect(),
                Some(RunError {
                    step: String::new(),
                    step_name: None,
                    message: e.message,
                }),
            );
        }
    };
    let saved: Option<FlowCheckpoint> = match checkpoint {
        Some(v) => match serde_json::from_value(v) {
            Ok(s) => Some(s),
            Err(_) => {
                return (
                    RunStatus::Failed,
                    vec![],
                    Some(RunError {
                        step: String::new(),
                        step_name: None,
                        message: "运行检查点损坏".into(),
                    }),
                );
            }
        },
        None => None,
    };
    let definition = mt_core::automation::flow_definition(a);
    if saved.as_ref().is_some_and(|s| s.definition != definition) {
        return (
            RunStatus::Failed,
            vec![],
            Some(RunError {
                step: String::new(),
                step_name: None,
                message: "运行版本与检查点不一致，已停止执行，请核实已写入的数据".into(),
            }),
        );
    }
    if let Some(s) = &saved {
        input = s.trigger_data.clone();
    }
    let completed_steps = match automations::execution_checkpoint(&pools.meta, run.id).await {
        Ok(Some(checkpoint)) if checkpoint.definition != definition => {
            return (
                RunStatus::Failed,
                vec![],
                Some(RunError {
                    step: String::new(),
                    step_name: None,
                    message: "自动化已重新发布，不能使用旧检查点续跑".into(),
                }),
            );
        }
        Ok(Some(checkpoint)) => checkpoint.completed,
        Ok(None) => json!({}),
        Err(error) => {
            return (
                RunStatus::Failed,
                vec![],
                Some(RunError {
                    step: String::new(),
                    step_name: None,
                    message: error.message,
                }),
            );
        }
    };

    // 触发记录按运行当时的值重新读；读不到（表或记录已删）→ 这次的步骤全部跳过
    let ctx_schema = tables::load_schema(&pools.meta, a.table_id).await.ok();
    // worker 没有请求身份：派生值（TODAY() 等）按 UTC 算，见 records::get 的说明
    let deleted = run.trigger.kind == mt_core::automation::TriggerType::RecordDeleted;
    let current_record = match run.trigger.record_id.filter(|_| !deleted) {
        Some(rid) => match records::schema_of(&pools.meta, rid).await {
            Ok(s) => records::get(&pools.data, &s, rid).await.ok(),
            Err(_) => None,
        },
        None => None,
    };
    let snapshot: Option<mt_core::record::Record> = input
        .get(if deleted { "before" } else { "after" })
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok());
    let record = snapshot.or(current_record);
    if run.trigger.record_id.is_some() && record.is_none() {
        let steps = a.steps.iter().map(skipped).collect();
        return (
            RunStatus::Failed,
            steps,
            Some(RunError {
                step: String::new(),
                step_name: None,
                message: "触发记录已删除，这次没有跑".into(),
            }),
        );
    }

    // 步骤涉及的表都要有字段清单：校验字段、把选项 id 显示成名字
    let mut schemas: HashMap<Uuid, TableSchema> = HashMap::new();
    let mut step_tables: HashMap<String, Uuid> = HashMap::new();
    for s in all_steps(&a.steps) {
        if let Some(t) = s.table_id() {
            step_tables.insert(s.key.clone(), t);
            if let Entry::Vacant(e) = schemas.entry(t)
                && let Ok(sc) = tables::load_schema(&pools.meta, t).await
            {
                e.insert(sc);
            }
        }
    }
    if let Some(sc) = &ctx_schema {
        schemas.insert(a.table_id, sc.clone());
    }

    if input.get("rows").is_none() {
        let uses_trigger_rows = a
            .steps
            .iter()
            .any(|step| step.to_value().to_string().contains("trigger.rows"));
        let rows = match (&record, &ctx_schema) {
            (Some(rec), Some(schema)) if uses_trigger_rows => {
                match source_rows(pools, schema, std::slice::from_ref(rec), tz).await {
                    Ok(rows) => json!(rows),
                    Err(e) => {
                        return (
                            RunStatus::Failed,
                            a.steps.iter().map(skipped).collect(),
                            Some(RunError {
                                step: String::new(),
                                step_name: None,
                                message: e.message,
                            }),
                        );
                    }
                }
            }
            _ => json!([]),
        };
        if let Some(obj) = input.as_object_mut() {
            obj.insert("rows".into(), rows);
            if !deleted && let Some(rec) = &record {
                obj.insert("after".into(), json!(rec));
            }
        }
    }
    let mut vars: HashMap<String, String> = input
        .get("vars")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    // 可选变量留空就当空值：{{vars.x}} 不会因为没填而中断运行；必填的由运行入口校验
    for v in a.trigger.variables() {
        if !v.required {
            vars.entry(v.key.clone()).or_default();
        }
    }
    // 可选的入站字段没随 Webhook 发来也当空值（null）：{{trigger.body.x}} 不会因为没填而中断运行，
    // 空值怎么处理由用它的步骤决定（新建记录写空 → 按字段的必填校验报错）
    if let TriggerConfig::WebhookReceived { fields, .. } = &a.trigger.config
        && let Some(body) = input.get_mut("body").and_then(Value::as_object_mut)
    {
        for f in fields.iter().filter(|f| !f.required) {
            body.entry(f.name.clone()).or_insert(Value::Null);
        }
    }
    let trigger = TriggerValues {
        field_id: run.trigger.field_id,
        time: run.trigger.time,
        date: run.trigger.date,
        view_id: run.trigger.view_id,
        data: input,
    };
    let mut ctx = RunCtx {
        record: record.as_ref(),
        item: None,
        step_path: vec![],
        trigger,
        vars: &vars,
        outputs: saved
            .as_ref()
            .map(|s| s.outputs.clone())
            .unwrap_or_default(),
        ctx_schema: ctx_schema.as_ref(),
        schemas: &schemas,
        step_tables: &step_tables,
        link_labels: HashMap::new(),
    };
    // 自动化以创建者的身份跑（合同 API-M4 §0.2）：创建者已不在空间、或不再是编辑者 → 这次不跑
    let user_id = run.created_by.unwrap_or(DEFAULT_ACTOR.user_id);
    // Base 已删（空间查不到）就按默认空间算：下面的角色检查自然过不了
    let workspace_id = bases::workspace_of(&pools.meta, a.base_id)
        .await
        .ok()
        .flatten()
        .unwrap_or(DEFAULT_WORKSPACE_ID);
    let role = auth::member_role(&pools.meta, workspace_id, user_id)
        .await
        .unwrap_or(None);
    if !role.is_some_and(|r| r >= Role::Editor) {
        let steps = a.steps.iter().map(skipped).collect();
        return (
            RunStatus::Failed,
            steps,
            Some(RunError {
                step: String::new(),
                step_name: None,
                message: "自动化的创建者已不在空间或权限不足，这次没有跑".into(),
            }),
        );
    }
    // 写记录时记成自动化身份；是谁触发的（手动跑、按钮点击）一并记上
    let mut actor = DEFAULT_ACTOR.as_kind(ActorKind::Automation);
    actor.user_id = user_id;
    actor.workspace_id = workspace_id;
    let actions = AtomicUsize::new(0);
    let env = Env {
        pools,
        client,
        tz,
        policy,
        actor,
        automation: a,
        run_id: run.id,
        workspace_id,
        actions: &actions,
        notifications: &notification_settings,
        completed_steps: &completed_steps,
        definition: &definition,
    };

    let mut results: Vec<StepResult> = saved
        .as_ref()
        .map(|s| s.results.clone())
        .unwrap_or_default();
    let mut failure: Option<String> = None;
    for (index, step) in a.steps.iter().enumerate() {
        if saved.as_ref().is_some_and(|s| index < s.index) {
            continue;
        }
        if let Some(completed) = completed_steps.get(&step.key) {
            if let Some(output) = completed.get("output") {
                ctx.set_output(&step.key, output.clone());
            }
            if let Some(result) = completed
                .get("result")
                .cloned()
                .and_then(|value| serde_json::from_value::<StepResult>(value).ok())
            {
                results.push(result);
            }
            continue;
        }
        if failure.is_some() {
            results.push(skipped(step));
            continue;
        }
        let t0 = Instant::now();
        let requests = ctx.link_requests(&step.to_value());
        if !requests.is_empty() {
            match links::display_labels(pools, &requests, tz).await {
                Ok(labels) => ctx.link_labels.extend(labels),
                Err(e) => tracing::warn!(error = %e, "读取自动化关联名称失败"),
            }
        }
        if let StepConfig::ImportRecords { input, plan } = &step.config {
            if let Some(user) = run.created_by {
                let allowed = async {
                    let role =
                        mt_db::auth::member_role(&pools.meta, mt_db::DEFAULT_WORKSPACE_ID, user)
                            .await?
                            .ok_or_else(|| {
                                mt_core::AppError::new(
                                    mt_core::ErrorCode::Forbidden,
                                    "执行人已无权限",
                                )
                            })?;
                    mt_db::permissions::for_table(&pools.meta, user, role, plan.table_id)
                        .await?
                        .check_import()
                }
                .await;
                if let Err(error) = allowed {
                    failure = Some(error.message.clone());
                    results.push(failed(step, error.message));
                    continue;
                }
            }
            let mut plan = plan.clone();
            if let Some(value) = ctx
                .trigger
                .data
                .get("createLinkedRecords")
                .and_then(|v| v.get(&step.key))
                .and_then(Value::as_bool)
            {
                plan.create_linked_records = value;
            }
            let mut rows =
                if let Some(s) = saved.as_ref().filter(|s| s.index == index && s.approved) {
                    s.rows.clone()
                } else {
                    let prepared = match ctx.resolve_string(input) {
                        Ok(v) => match tokio::time::timeout_at(
                            deadline,
                            mt_flow::data::preview(pools, v, &plan, tz),
                        )
                        .await
                        {
                            Ok(result) => result.map_err(|e| e.message),
                            Err(_) => Err("生成导入预览超时".into()),
                        },
                        Err(e) => Err(e),
                    };
                    match prepared {
                        Ok(rows) => rows,
                        Err(e) => {
                            failure = Some(e.clone());
                            results.push(failed(step, e));
                            continue;
                        }
                    }
                };
            if !saved
                .as_ref()
                .is_some_and(|s| s.index == index && s.approved)
                && let Some(errors) = input_errors(&ctx, input).and_then(|v| v.as_object().cloned())
            {
                for row in &mut rows {
                    if let Some(issue) = errors
                        .get(&row.number.to_string())
                        .and_then(mt_flow::data::RowIssue::from_value)
                    {
                        row.status = "review".into();
                        row.action = "review".into();
                        row.reason = Some(issue.text());
                        row.issue = Some(issue);
                    }
                }
            }
            let needs_review = rows.iter().any(|r| r.status == "review");
            let confirm = plan.execution_mode == mt_core::import_plan::ExecutionMode::Confirm
                && !saved
                    .as_ref()
                    .is_some_and(|s| s.index == index && s.approved);
            if needs_review || confirm {
                let state = FlowCheckpoint {
                    index,
                    outputs: ctx.outputs.clone(),
                    results: results.clone(),
                    rows,
                    approved: false,
                    trigger_data: ctx.trigger.data.clone(),
                    definition: definition.clone(),
                };
                return match automations::flow_checkpoint(&pools.meta, run.id, json!(state)).await {
                    Ok(()) => (RunStatus::Review, results, None),
                    Err(e) => (
                        RunStatus::Failed,
                        results,
                        Some(RunError {
                            step: step.key.clone(),
                            step_name: step.name.clone(),
                            message: e.message,
                        }),
                    ),
                };
            }
            // 写入前持久化检查点，执行方中断后可用逐行幂等标记继续写入。
            if !saved
                .as_ref()
                .is_some_and(|s| s.index == index && s.approved)
            {
                let state = FlowCheckpoint {
                    index,
                    outputs: ctx.outputs.clone(),
                    results: results.clone(),
                    rows: rows.clone(),
                    approved: true,
                    trigger_data: ctx.trigger.data.clone(),
                    definition: definition.clone(),
                };
                if let Err(e) =
                    automations::flow_checkpoint(&pools.meta, run.id, json!(state)).await
                {
                    failure = Some(e.message.clone());
                    results.push(failed(step, e.message));
                    continue;
                }
            }
            let write = write_ctx(actor, a.id, run.id);
            let written = tokio::time::timeout_at(
                deadline,
                mt_flow::data::write(pools, &plan, &mut rows, run.id, index, write, tz),
            )
            .await;
            let timed_out = written.is_err();
            match written {
                Ok(Err(e)) => {
                    failure = Some(e.message.clone());
                    results.push(failed(step, e.message));
                    continue;
                }
                Err(_) => {
                    for row in rows.iter_mut().filter(|r| r.status == "ready") {
                        row.reason = Some("写入超时，核对后可继续".into());
                    }
                }
                Ok(Ok(())) => {}
            }
            if timed_out || rows.iter().any(|r| r.status == "review") {
                let state = FlowCheckpoint {
                    index,
                    outputs: ctx.outputs.clone(),
                    results: results.clone(),
                    rows,
                    approved: false,
                    trigger_data: ctx.trigger.data.clone(),
                    definition: definition.clone(),
                };
                return match automations::flow_checkpoint(&pools.meta, run.id, json!(state)).await {
                    Ok(()) => (RunStatus::Review, results, None),
                    Err(e) => (
                        RunStatus::Failed,
                        results,
                        Some(RunError {
                            step: step.key.clone(),
                            step_name: step.name.clone(),
                            message: e.message,
                        }),
                    ),
                };
            }
            let created = rows.iter().filter(|r| r.status == "created").count();
            let updated = rows.iter().filter(|r| r.status == "updated").count();
            let skipped_rows: Vec<_> = rows
                .iter()
                .filter(|r| r.status == "skip")
                .map(|r| json!({"number": r.number, "reason": r.reason}))
                .collect();
            let skipped_count = skipped_rows.len();
            let written: Vec<_> = rows
                .iter()
                .filter(|r| matches!(r.status.as_str(), "created" | "updated"))
                .map(|r| &r.cells)
                .collect();
            ctx.set_output(
                &step.key,
                json!({"created":created,"updated":updated,"skipped":skipped_count,
                    "rows":written,"skippedRows":skipped_rows}),
            );
            results.push(StepResult {
                key: step.key.clone(),
                name: step.name.clone(),
                kind: step.step_type(),
                status: StepStatus::Success,
                ms: elapsed_ms(t0),
                error: None,
                detail: Some(json!({"created":created,"updated":updated,"skipped":skipped_count})),
            });
            let result = results.last().expect("just pushed").clone();
            if let Err(error) = automations::save_execution_checkpoint(
                &pools.meta,
                run.id,
                &step.key,
                &definition,
                json!({"output":ctx.lookup(&format!("steps.{}",step.key)),"result":result}),
            )
            .await
            {
                results.pop();
                failure = Some(error.message.clone());
                results.push(failed(step, error.message));
            }
            continue;
        }
        let previous_path = std::mem::replace(&mut ctx.step_path, vec![step.key.clone()]);
        let work = run_step(&env, &mut ctx, step);
        let outcome = match tokio::time::timeout_at(deadline, work).await {
            Ok(r) => r,
            Err(_) => Err("运行超过 2 分钟，中止".into()),
        };
        ctx.step_path = previous_path;
        let ms = elapsed_ms(t0);
        match outcome {
            Ok((output, detail)) => {
                ctx.set_output(&step.key, output);
                let result = StepResult {
                    key: step.key.clone(),
                    name: step.name.clone(),
                    kind: step.step_type(),
                    status: StepStatus::Success,
                    ms,
                    error: None,
                    detail,
                };
                let output = ctx
                    .lookup(&format!("steps.{}", step.key))
                    .unwrap_or(Value::Null);
                results.push(result.clone());
                if let Err(error) = automations::save_execution_checkpoint(
                    &pools.meta,
                    run.id,
                    &step.key,
                    &definition,
                    json!({"output":output,"result":result}),
                )
                .await
                {
                    results.pop();
                    failure = Some(error.message.clone());
                    results.push(failed(step, error.message));
                }
            }
            Err(message) => {
                results.push(StepResult {
                    key: step.key.clone(),
                    name: step.name.clone(),
                    kind: step.step_type(),
                    status: StepStatus::Failed,
                    ms,
                    error: Some(message.clone()),
                    detail: None,
                });
                failure = Some(message);
            }
        }
    }
    match failure {
        None => (RunStatus::Success, results, None),
        Some(message) => {
            let failed_step = results
                .iter()
                .rev()
                .find(|r| r.status == StepStatus::Failed);
            let step = failed_step.map(|r| r.key.clone()).unwrap_or_default();
            let step_name = failed_step.and_then(|r| r.name.clone());
            (
                RunStatus::Failed,
                results,
                Some(RunError {
                    step,
                    step_name,
                    message,
                }),
            )
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FlowCheckpoint {
    index: usize,
    outputs: Vec<(String, Value)>,
    results: Vec<StepResult>,
    rows: Vec<mt_flow::data::FlowRow>,
    approved: bool,
    trigger_data: Value,
    definition: Value,
}

/// 把一段节点配置里的模板（{{vars.*}} / {{trigger.*}} / {{steps.*}}）换成运行时的值，再还原成原类型。
/// 模板换出来的值一律是文本：按字段类型把数字、勾选、选项列表转回查询要的形状，
/// 这样 {{vars.*}} / {{steps.*}} 既能填文本，也能填数字、日期和选项。
fn coerce_filter(schema: &TableSchema, filter: &mut FilterGroup) -> Result<(), String> {
    for node in &mut filter.children {
        match node {
            FilterNode::Group(group) => coerce_filter(schema, group)?,
            FilterNode::Rule(rule) => {
                let Some(field) = schema.get_str(&rule.field_id) else {
                    continue;
                };
                let list = matches!(
                    rule.op,
                    FilterOp::In
                        | FilterOp::NotIn
                        | FilterOp::ContainsAll
                        | FilterOp::NotContainsAll
                );
                for value in [&mut rule.value, &mut rule.value2].into_iter().flatten() {
                    let Value::String(text) = value else {
                        continue;
                    };
                    if text.trim().is_empty() {
                        return Err(format!(
                            "字段「{}」的筛选值为空，请检查引用的变量或步骤输出",
                            field.name
                        ));
                    }
                    let parts: Vec<&str> = if list {
                        text.split([',', '，'])
                            .map(str::trim)
                            .filter(|p| !p.is_empty())
                            .collect()
                    } else {
                        vec![text.as_str()]
                    };
                    let mut out = Vec::with_capacity(parts.len());
                    for part in parts {
                        out.push(coerce_scalar(field, part)?);
                    }
                    *value = if list {
                        Value::Array(out)
                    } else {
                        out.pop().unwrap_or(Value::Null)
                    };
                }
            }
        }
    }
    Ok(())
}

/// 单个筛选值：数字字段要数字，勾选要布尔，其余（文本、选项 id、日期）保持文本。
fn coerce_scalar(field: &FieldDef, raw: &str) -> Result<Value, String> {
    let text = raw.trim();
    match field.ty {
        FieldType::Number | FieldType::AutoNumber => text
            .parse::<i64>()
            .map(|i| json!(i))
            .or_else(|_| text.parse::<f64>().map(|f| json!(f)))
            .map_err(|_| format!("字段「{}」要比较数字，取到的是「{}」", field.name, raw)),
        FieldType::Checkbox => match text {
            "true" | "1" | "是" | "已勾选" => Ok(Value::Bool(true)),
            "false" | "0" | "否" | "未勾选" => Ok(Value::Bool(false)),
            other => Err(format!(
                "字段「{}」要勾选状态，取到的是「{}」",
                field.name, other
            )),
        },
        _ => Ok(Value::String(text.to_owned())),
    }
}

/// 行数据来自处理节点时，同时传递该节点记录的逐行错误。
fn input_errors(ctx: &RunCtx<'_>, input: &str) -> Option<Value> {
    let path = input.strip_prefix("{{")?.strip_suffix("}}")?;
    let parent = path.strip_suffix(".rows")?;
    if !parent.starts_with("steps.") {
        return None;
    }
    ctx.lookup(&format!("{parent}.errors"))
}

fn failed(step: &Step, message: String) -> StepResult {
    StepResult {
        key: step.key.clone(),
        name: step.name.clone(),
        kind: step.step_type(),
        status: StepStatus::Failed,
        ms: 0,
        error: Some(message),
        detail: None,
    }
}

fn skipped(step: &Step) -> StepResult {
    StepResult {
        key: step.key.clone(),
        name: step.name.clone(),
        kind: step.step_type(),
        status: StepStatus::Skipped,
        ms: 0,
        error: None,
        detail: None,
    }
}

fn elapsed_ms(t0: Instant) -> u64 {
    t0.elapsed().as_millis().min(u128::from(u32::MAX)) as u64
}

/// 一条运行执行期间不变的东西。
struct Env<'a> {
    pools: &'a Pools,
    client: &'a reqwest::Client,
    tz: Tz,
    /// 模型调用策略（系统设置：允许内网、是否落 llm_call）
    policy: ModelPolicy,
    actor: Actor,
    automation: &'a Automation,
    run_id: Uuid,
    /// 自动化所在 Base 的空间
    workspace_id: Uuid,
    actions: &'a AtomicUsize,
    notifications: &'a NotificationSettings,
    completed_steps: &'a Value,
    definition: &'a Value,
}

/// 行数据使用显示文本。关联字段存储 ID，批量读取目标主字段后再投影。
async fn source_rows(
    pools: &Pools,
    schema: &TableSchema,
    records: &[Record],
    tz: Tz,
) -> Result<Vec<Value>, AppError> {
    let mut labels: HashMap<Uuid, HashMap<Uuid, String>> = HashMap::new();
    let mut lookups: HashMap<Uuid, FieldDef> = HashMap::new();
    for field in &schema.fields {
        if let Some((target, target_field)) = mt_core::export::lookup_target(schema, field) {
            let target_schema = tables::load_schema(&pools.meta, target).await?;
            if let Some(target_field) = target_schema.get(target_field) {
                lookups.insert(field.id, target_field.clone());
            }
        }
        let Some((target, _, _)) = field.link_options() else {
            continue;
        };
        let mut ids: Vec<_> = records
            .iter()
            .filter_map(|r| r.data.get(field.id.to_string()).and_then(Value::as_array))
            .flatten()
            .filter_map(|v| v.as_str().and_then(|s| Uuid::parse_str(s).ok()))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            continue;
        }
        let target = tables::load_schema(&pools.meta, target).await?;
        let found = links::record_labels(&pools.data, &target, &Scope::all(), &ids, tz).await?;
        labels.insert(field.id, found.into_iter().collect());
    }
    Ok(records
        .iter()
        .map(|record| {
            let mut row = Map::new();
            for field in &schema.fields {
                let value = record
                    .derived
                    .as_ref()
                    .and_then(|d| d.get(&field.id.to_string()))
                    .or_else(|| record.data.get(field.id.to_string()))
                    .unwrap_or(&Value::Null);
                let text = match (labels.get(&field.id), value.as_array()) {
                    (names, Some(ids)) if field.ty.is_link() => ids
                        .iter()
                        .map(|id| {
                            id.as_str()
                                .and_then(|s| Uuid::parse_str(s).ok())
                                .and_then(|id| names.and_then(|names| names.get(&id)))
                                .filter(|name| !name.is_empty())
                                .cloned()
                                .unwrap_or_else(|| "记录不可用".to_string())
                        })
                        .collect::<Vec<_>>()
                        .join(","),
                    (_, Some(values))
                        if mt_core::export::lookup_target(schema, field).is_some() =>
                    {
                        match lookups.get(&field.id) {
                            Some(target) => values
                                .iter()
                                .map(|v| mt_core::webhook::display_text(Some(target), v))
                                .collect::<Vec<_>>()
                                .join(","),
                            None => "查找引用不可用".to_string(),
                        }
                    }
                    _ => mt_core::webhook::display_text(Some(field), value),
                };
                row.insert(field.name.clone(), json!(text));
            }
            Value::Object(row)
        })
        .collect())
}

/// 执行一步。成功返回 (给后面模板用的输出, 写进运行日志的摘要)；失败返回原因（只写路径名，不写值）。
async fn run_step(
    env: &Env<'_>,
    ctx: &mut RunCtx<'_>,
    step: &Step,
) -> Result<(Value, Option<Value>), String> {
    if env.actions.fetch_add(1, Ordering::Relaxed) >= MAX_ACTIONS_PER_RUN {
        return Err(format!("单次运行最多执行 {MAX_ACTIONS_PER_RUN} 个动作"));
    }
    let Env {
        pools,
        client,
        tz,
        policy,
        actor,
        automation: a,
        run_id,
        workspace_id,
        ..
    } = env;
    match &step.config {
        StepConfig::Branch {
            source,
            condition,
            then_steps,
            else_steps,
        } => {
            let source_record = match source {
                BranchSource::Trigger => ctx.record.cloned().ok_or("分支没有触发记录")?,
                BranchSource::Item => ctx
                    .item
                    .as_ref()
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .ok_or("分支没有当前循环项")?,
                BranchSource::Step { step_key, index } => ctx
                    .lookup(&format!("steps.{step_key}.records.{index}"))
                    .and_then(|v| serde_json::from_value(v).ok())
                    .ok_or("分支来源记录不存在")?,
            };
            let matches = record_matches(env, ctx, &source_record, condition).await?;
            let branch = if matches { then_steps } else { else_steps };
            let nested = run_nested(env, ctx, branch, step.key.as_str()).await?;
            Ok((
                json!({"matched":matches,"steps":nested}),
                Some(json!({"matched":matches,"steps":nested})),
            ))
        }
        StepConfig::Loop {
            find_step_key,
            steps,
        } => {
            let records = ctx
                .lookup(&format!("steps.{find_step_key}.records"))
                .and_then(|v| v.as_array().cloned())
                .ok_or("循环需要前置查询步骤")?;
            if records.len() > 100 {
                return Err("循环查询结果不能超过 100 行".into());
            }
            let previous_item = ctx.item.take();
            let start_outputs = ctx.outputs.len();
            let mut completed = 0usize;
            let mut outcomes = Vec::new();
            for (index, raw) in records.iter().enumerate() {
                let mut item = raw.as_object().cloned().ok_or("循环记录格式无效")?;
                if let Some(data) = item.get("data").and_then(Value::as_object).cloned() {
                    for (k, v) in data {
                        item.entry(k).or_insert(v);
                    }
                }
                item.insert("index".into(), json!(index));
                ctx.item = Some(Value::Object(item));
                outcomes.push(json!({"index":index,"steps":run_nested(env, ctx, steps, &format!("{}/{index}", step.key)).await?}));
                ctx.outputs.truncate(start_outputs);
                completed += 1;
            }
            ctx.item = previous_item;
            Ok((
                json!({"processed":completed}),
                Some(json!({"processed":completed,"items":outcomes})),
            ))
        }
        StepConfig::FilterData { input, conditions } => {
            let value = ctx.resolve_string(input)?;
            // 条件值里的 {{vars.*}} 等模板先换成运行时的值
            let conditions = ctx.resolve_typed(conditions, "过滤条件")?;
            let output = mt_flow::data::filter_rows(value, input_errors(ctx, input), &conditions)
                .map_err(|e| e.message)?;
            let count = output["count"].clone();
            Ok((output, Some(json!({"count":count}))))
        }
        StepConfig::JoinData(m) | StepConfig::Deduplicate(m) => {
            let mut cfg = m.clone();
            cfg.when = ctx.resolve_typed(&cfg.when, "关联条件")?;
            cfg.candidates = ctx.resolve_typed(&cfg.candidates, "来源条件")?;
            let mut source = None;
            if let Some(id) = cfg.table_id {
                let schema = table_schema(ctx, id)?;
                for key in cfg
                    .source_keys
                    .iter_mut()
                    .chain(cfg.mappings.iter_mut().map(|m| &mut m.source))
                {
                    *key = schema
                        .get_str(key)
                        .ok_or("关联来源字段不存在")?
                        .name
                        .clone();
                }
                let mut cursor = None;
                let mut lookup = Vec::new();
                loop {
                    let query = RecordQuery {
                        cursor,
                        limit: Some(1000),
                        ..Default::default()
                    };
                    let page = records::search(&pools.data, schema, &query, None, Vec::new(), *tz)
                        .await
                        .map_err(|e| e.message)?;
                    if lookup.len() + page.records.len() > 20000 {
                        return Err("关联来源超过 20000 行".into());
                    }
                    let mut batch = source_rows(pools, schema, &page.records, *tz)
                        .await
                        .map_err(|e| e.message)?;
                    for row in &mut batch {
                        if let Some(obj) = row.as_object_mut() {
                            obj.retain(|k, _| cfg.sources().any(|s| s == k));
                        }
                    }
                    lookup.extend(batch);
                    cursor = page.next_cursor;
                    if cursor.is_none() {
                        break;
                    }
                }
                source = Some(Value::Array(lookup));
            }
            let output = mt_flow::data::match_rows(
                ctx.resolve_string(&cfg.input)?,
                input_errors(ctx, &cfg.input),
                source,
                &cfg,
                &step.key,
            )
            .map_err(|e| e.message)?;
            let detail = json!({"count":output["count"],"matched":output["matched"],"skipped":output["skipped"]});
            Ok((output, Some(detail)))
        }
        StepConfig::DropColumns { input, columns } => {
            let value = ctx.resolve_string(input)?;
            let output = mt_flow::data::drop_columns(value, input_errors(ctx, input), columns)
                .map_err(|e| e.message)?;
            let count = output["count"].clone();
            Ok((output, Some(json!({"count":count}))))
        }
        StepConfig::ProcessData { input, operations } => {
            let value = ctx.resolve_string(input)?;
            // 操作里的 {{vars.*}} 等模板先换成运行时的值
            let operations = ctx.resolve_typed(operations, "处理操作")?;
            // 这一步里每次模型调用落一行 llm_call：来路 = 自动化运行（方案 §3.4）
            let call = mt_flow::models::CallContext {
                origin: Some(mt_db::llm_calls::Origin::Automation),
                run_id: Some(*run_id),
                step_id: Some(step.key.clone()),
                step_name: step.name.clone(),
                base_id: Some(a.base_id),
                actor_id: Some(actor.user_id),
                ..Default::default()
            };
            let output = mt_flow::data::process_many(
                pools,
                value,
                input_errors(ctx, input),
                &operations,
                &step.key,
                step.name.as_deref().unwrap_or(&step.key),
                &call,
                *policy,
            )
            .await
            .map_err(|e| e.message)?;
            let count = output["count"].clone();
            // 有多少行带着错误（这个节点新产生的 + 上游传下来的）
            let review = output["errors"].as_object().map(|m| m.len()).unwrap_or(0);
            Ok((output, Some(json!({"count":count,"review":review}))))
        }
        StepConfig::ImportRecords { .. } => Err("导入节点需要由工作流执行".into()),
        StepConfig::UpdateRecord {
            table_id,
            target,
            fields,
        } => {
            let schema = table_schema(ctx, *table_id)?;
            if fields.is_empty() {
                return Err("没有要更新的字段".into());
            }
            let patch = resolve_fields(ctx, schema, fields)?;
            let ids = target_ids(ctx, target, ctx.record.map(|r| r.id))?;
            let mut updated = 0u64;
            // worker 没有请求身份：写响应里的派生值按 UTC 算（这里只用到条数）
            for id in ids {
                records::update(
                    &pools.data,
                    schema,
                    write_ctx(*actor, a.id, *run_id),
                    id,
                    None,
                    Value::Object(patch.clone()),
                )
                .await
                .map_err(write_error)?;
                updated += 1;
            }
            Ok((
                json!({ "updated": updated }),
                Some(json!({ "updated": updated })),
            ))
        }
        StepConfig::CreateRecord { table_id, fields } => {
            let schema = table_schema(ctx, *table_id)?;
            let input = resolve_fields(ctx, schema, fields)?;
            // worker 没有请求身份：写响应里的派生值按 UTC 算（这里只用到 id）
            // 入站 Webhook 的运行带来源事件：同一事件、同一节点在这张表只落一条（唯一索引兜底）
            let source = webhook_source(ctx, a);
            let rec = match records::insert(
                &pools.data,
                schema,
                write_ctx_with(*actor, a.id, *run_id, source.as_ref()),
                Value::Object(input),
            )
            .await
            {
                Ok(rec) => (rec.id, false),
                // 上次执行在「记录已写入、检查点还没存」时崩了：取回已经落的那条，不重复
                Err(e) if source.is_some() && is_source_duplicate(&e) => {
                    let (event_id, step_key) = source
                        .as_ref()
                        .map(|(e, s)| (e.as_str(), s.as_str()))
                        .unwrap();
                    let existing =
                        records::find_id_by_source(&pools.data, *table_id, event_id, step_key)
                            .await
                            .map_err(write_error)?
                            .ok_or_else(|| write_error(e))?;
                    (existing, true)
                }
                Err(e) => return Err(write_error(e)),
            };
            Ok((json!({ "recordId": rec.0, "replayed": rec.1 }), None))
        }
        StepConfig::FindRecords {
            table_id,
            filter,
            sort,
            limit,
        } => {
            let schema = table_schema(ctx, *table_id)?;
            let filter = match filter {
                None => None,
                Some(f) => {
                    let raw = serde_json::to_value(f).map_err(|e| e.to_string())?;
                    let resolved = ctx.resolve(&raw)?;
                    let mut group: FilterGroup = serde_json::from_value(resolved)
                        .map_err(|_| "筛选条件里的模板换出来的值不合用".to_string())?;
                    coerce_filter(schema, &mut group)?;
                    Some(group)
                }
            };
            let query = RecordQuery {
                filter: Maybe::Set(filter),
                sort: Maybe::Set(Some(sort.clone())),
                limit: Some(u64::from(*limit)),
                ..Default::default()
            };
            let page = records::search(&pools.data, schema, &query, None, Vec::new(), *tz)
                .await
                .map_err(|e| e.message)?;
            let found: Vec<Value> = page
                .records
                .iter()
                .map(|r| serde_json::to_value(r).unwrap_or(Value::Null))
                .collect();
            let rows = source_rows(pools, schema, &page.records, *tz)
                .await
                .map_err(|e| e.message)?;
            Ok((
                json!({ "count": found.len(), "records": found, "rows": rows }),
                Some(json!({ "count": found.len() })),
            ))
        }
        StepConfig::RunAutomation {
            automation_id,
            variables,
        } => {
            let vars = variables
                .iter()
                .map(|(k, v)| Ok((k.clone(), resolve_text(ctx, v)?)))
                .collect::<Result<HashMap<_, _>, String>>()?;
            let id = automations::enqueue_child(
                &pools.meta,
                *run_id,
                &ctx.step_path.join("/"),
                *automation_id,
                vars,
            )
            .await
            .map_err(|e| e.message)?;
            let output = json!({"childRunId":id,"automationId":automation_id});
            Ok((output.clone(), Some(output)))
        }
        StepConfig::AiGenerate {
            connection_id,
            prompt,
            input_fields,
            max_tokens,
            output_keys,
        } => {
            let schema = ctx.ctx_schema.ok_or("触发表不存在")?;
            let record = ctx.record.ok_or("缺少触发记录")?;
            let role = mt_db::auth::member_role(&pools.meta, *workspace_id, actor.user_id)
                .await
                .map_err(|e| e.message)?
                .filter(|r| *r >= mt_core::role::Role::Editor)
                .ok_or("执行人已无编辑权限")?;
            let scope =
                mt_db::permissions::for_table(&pools.meta, actor.user_id, role, schema.table_id)
                    .await
                    .map_err(|e| e.message)?;
            if !scope.is_all() {
                return Err("模型调用需要完整的表访问权限".into());
            }
            scope.check_export().map_err(|e| e.message)?;
            let mut input = json!({});
            for id in input_fields {
                let field = schema
                    .get(*id)
                    .filter(|f| f.model_input())
                    .ok_or("输入字段不可用")?;
                input[&field.name] = record.data[id.to_string()].clone();
            }
            let call = mt_flow::models::CallContext {
                origin: Some(mt_db::llm_calls::Origin::Automation),
                run_id: Some(*run_id),
                step_id: Some(step.key.clone()),
                step_name: step.name.clone(),
                base_id: Some(a.base_id),
                actor_id: Some(actor.user_id),
                ..Default::default()
            };
            let value = mt_flow::models::generate(
                pools,
                *connection_id,
                input,
                prompt,
                output_keys,
                *max_tokens,
                (&call, *policy),
            )
            .await
            .map_err(|e| e.message)?;
            Ok((json!({"result":value}), Some(json!({"generated":true}))))
        }
        StepConfig::SendNotification {
            to,
            channels,
            title,
            body,
            record_id,
        } => {
            let title = resolve_text(ctx, title)?;
            let body = match body {
                None => None,
                Some(b) => Some(resolve_text(ctx, b)?),
            };
            // 点进去看的那条记录：记录已删就不带链接
            let (table_id, record_id) = match record_id {
                None => (None, None),
                Some(t) => {
                    let rid = parse_uuid(ctx.resolve_string(t)?, "通知要带的记录")?;
                    match records::schema_of(&pools.meta, rid).await {
                        Ok(s) => (Some(s.table_id), Some(rid)),
                        Err(_) => (None, None),
                    }
                }
            };
            // 保存后成员可能被移出空间；执行时再按当前有效成员集筛一次。
            let members = auth::list_members(&pools.meta, *workspace_id)
                .await
                .map_err(|e| e.message)?;
            let member_ids: HashSet<Uuid> = members.iter().map(|m| m.user_id).collect();
            let users: Vec<Uuid> = match to {
                To::Base => members.into_iter().map(|m| m.user_id).collect(),
                To::Users { user_ids } => user_ids
                    .iter()
                    .copied()
                    .filter(|id| member_ids.contains(id))
                    .collect(),
            };
            if users.is_empty() {
                return Err("通知没有有效收件人".into());
            }
            for channel in channels {
                match channel {
                    NotificationChannel::Email if !env.notifications.smtp.enabled => {
                        return Err("邮件渠道尚未配置".into());
                    }
                    NotificationChannel::DingTalk if !env.notifications.dingtalk.enabled => {
                        return Err("钉钉群机器人尚未配置".into());
                    }
                    NotificationChannel::WeCom if !env.notifications.wecom.enabled => {
                        return Err("企业微信群机器人尚未配置".into());
                    }
                    _ => {}
                }
            }
            let mut deliveries = Vec::new();
            for channel in channels {
                match channel {
                    NotificationChannel::InApp => {}
                    NotificationChannel::Email => {
                        for user_id in &users {
                            deliveries.push(mt_db::notification_deliveries::NewDelivery {
                                run_id: *run_id,
                                base_id: a.base_id,
                                step_path: ctx.step_path.join("/"),
                                channel: "email".into(),
                                recipient_key: user_id.to_string(),
                                recipient_id: Some(*user_id),
                                title: title.clone(),
                                body: body.clone(),
                            });
                        }
                    }
                    NotificationChannel::DingTalk => {
                        deliveries.push(mt_db::notification_deliveries::NewDelivery {
                            run_id: *run_id,
                            base_id: a.base_id,
                            step_path: ctx.step_path.join("/"),
                            channel: "dingtalk".into(),
                            recipient_key: "dingtalk".into(),
                            recipient_id: None,
                            title: title.clone(),
                            body: body.clone(),
                        });
                    }
                    NotificationChannel::WeCom => {
                        deliveries.push(mt_db::notification_deliveries::NewDelivery {
                            run_id: *run_id,
                            base_id: a.base_id,
                            step_path: ctx.step_path.join("/"),
                            channel: "wecom".into(),
                            recipient_key: "wecom".into(),
                            recipient_id: None,
                            title: title.clone(),
                            body: body.clone(),
                        });
                    }
                }
            }
            let rows: Vec<NewNotification> = if channels.contains(&NotificationChannel::InApp) {
                users
                    .iter()
                    .copied()
                    .map(|user_id| {
                        NewNotification::automation(
                            user_id,
                            a.base_id,
                            a.id,
                            *run_id,
                            title.clone(),
                            body.clone(),
                            table_id,
                            record_id,
                        )
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let (ids, queued) = mt_db::notification_deliveries::enqueue_with_in_app(
                &pools.meta,
                &rows,
                &deliveries,
            )
            .await
            .map_err(|e| e.message)?;
            let notified = ids.len();
            let notification_id = ids.first().copied();
            Ok((
                json!({ "notificationId": notification_id, "queued": queued }),
                Some(json!({ "notified": notified, "queued": queued })),
            ))
        }
        StepConfig::HttpRequest {
            url,
            method,
            headers,
            body,
        } => http_request(client, ctx, a.id, url, method, headers, body).await,
    }
}

async fn run_nested(
    env: &Env<'_>,
    ctx: &mut RunCtx<'_>,
    steps: &[Step],
    prefix: &str,
) -> Result<Vec<Value>, String> {
    let start = ctx.outputs.len();
    let previous_path = ctx.step_path.clone();
    for segment in prefix.split('/').skip(1) {
        if !segment.is_empty() {
            ctx.step_path.push(segment.to_string());
        }
    }
    let mut outcomes = Vec::new();
    for step in steps {
        let started = Instant::now();
        ctx.step_path.push(step.key.clone());
        let path = ctx.step_path.join("/");
        if let Some(completed) = env.completed_steps.get(&path) {
            if let Some(output) = completed.get("output") {
                ctx.set_output(&step.key, output.clone());
            }
            if let Some(outcome) = completed.get("nested") {
                outcomes.push(outcome.clone());
            }
            ctx.step_path.pop();
            continue;
        }
        let (output, _) = match Box::pin(run_step(env, ctx, step)).await {
            Ok(value) => value,
            Err(error) => {
                ctx.outputs.truncate(start);
                ctx.step_path = previous_path;
                return Err(format!("{prefix}/{}/{}", step.key, error));
            }
        };
        ctx.step_path.pop();
        ctx.set_output(&step.key, output);
        let outcome = json!({"path":path,"status":"success","ms":elapsed_ms(started)});
        let output = ctx
            .lookup(&format!("steps.{}", step.key))
            .unwrap_or(Value::Null);
        if let Err(error) = automations::save_execution_checkpoint(
            &env.pools.meta,
            env.run_id,
            &path,
            env.definition,
            json!({"output":output,"nested":outcome}),
        )
        .await
        {
            ctx.outputs.truncate(start);
            ctx.step_path = previous_path;
            return Err(error.message);
        }
        outcomes.push(outcome);
    }
    ctx.outputs.truncate(start);
    ctx.step_path = previous_path;
    Ok(outcomes)
}

async fn record_matches(
    env: &Env<'_>,
    ctx: &RunCtx<'_>,
    record: &Record,
    condition: &FilterGroup,
) -> Result<bool, String> {
    let schema = table_schema(ctx, record.table_id)?;
    let mut group: FilterGroup = ctx.resolve_typed(condition, "分支条件")?;
    coerce_filter(schema, &mut group)?;
    let mut cursor = None;
    let mut scanned = 0usize;
    loop {
        let query = RecordQuery {
            filter: Maybe::Set(Some(group.clone())),
            limit: Some(1000),
            cursor,
            ..Default::default()
        };
        let page = records::search(&env.pools.data, schema, &query, None, Vec::new(), env.tz)
            .await
            .map_err(|e| e.message)?;
        if page.records.iter().any(|r| r.id == record.id) {
            return Ok(true);
        }
        scanned += page.records.len();
        if page.next_cursor.is_none() || page.records.is_empty() {
            return Ok(false);
        }
        if scanned >= 100_000 {
            return Err("分支条件匹配记录超过 100000 行，无法安全判断".into());
        }
        cursor = page.next_cursor;
    }
}

fn table_schema<'a>(ctx: &RunCtx<'a>, table_id: Uuid) -> Result<&'a TableSchema, String> {
    ctx.schemas
        .get(&table_id)
        .ok_or_else(|| "目标表已删除".to_string())
}

/// 以自动化身份写记录：事件里 actor.kind = automation、source 带 automationId / runId（禁链靠它）。
fn write_ctx(actor: Actor, automation_id: Uuid, run_id: Uuid) -> WriteCtx {
    write_ctx_with(actor, automation_id, run_id, None)
}

/// 同 [write_ctx]；入站 Webhook 的运行再带上 eventId / stepKey，记录据此按来源事件去重（T3）。
fn write_ctx_with(
    actor: Actor,
    automation_id: Uuid,
    run_id: Uuid,
    source: Option<&(String, String)>,
) -> WriteCtx {
    let mut src = json!({ "automationId": automation_id, "runId": run_id });
    if let Some((event_id, step_key)) = source {
        src["eventId"] = json!(event_id);
        src["stepKey"] = json!(step_key);
    }
    WriteCtx::from(actor).with_source(src)
}

/// 这次运行的来源事件（eventId, stepKey）：只有 webhook_received 的自动化、且运行输入里带事件号才有。
fn webhook_source(ctx: &RunCtx<'_>, a: &Automation) -> Option<(String, String)> {
    if !matches!(a.trigger.config, TriggerConfig::WebhookReceived { .. }) {
        return None;
    }
    let event_id = ctx.trigger.data.get("eventId")?.as_str()?.to_owned();
    // 不同自动化或不同循环迭代是各自的写入。重放同一路径才复用已创建的记录。
    Some((event_id, format!("{}/{}", a.id, ctx.step_path.join("/"))))
}

/// 撞了来源事件的唯一索引（record_source_event_unique）：同一次投递重跑时已经落过库。
/// 按约束名认，不靠「值重复但没说是哪个字段」猜——别的唯一索引冲突不算。
fn is_source_duplicate(e: &AppError) -> bool {
    e.code == ErrorCode::DuplicateValue
        && mt_db::error::is_unique_constraint(e, mt_db::records::RECORD_SOURCE_EVENT_UNIQUE)
}

/// 写记录时的错误：记录没了就说人话，其余（必填、类型不对）原样带出字段名。
fn write_error(e: AppError) -> String {
    if e.code == ErrorCode::ResourceNotFound {
        "目标记录已删除".into()
    } else {
        e.message
    }
}

/// 更新哪些记录：触发记录 / 指定的记录 / 前面某个步骤的产出——
/// 「查询记录」更新查到的每一条（查不到 = 更新 0 条，不算失败）；
/// 引用「新建记录」是旧语义，更新它建出的那一条，保留兼容。
fn target_ids(
    ctx: &RunCtx<'_>,
    target: &Target,
    trigger_record: Option<Uuid>,
) -> Result<Vec<Uuid>, String> {
    match target {
        Target::Trigger => Ok(vec![
            trigger_record.ok_or_else(|| "这次运行没有触发记录".to_string())?,
        ]),
        Target::Record { record_id } => Ok(vec![parse_uuid(
            ctx.resolve_string(record_id)?,
            "目标记录",
        )?]),
        Target::Step { step_key } => {
            let out = ctx
                .lookup(&format!("steps.{step_key}"))
                .ok_or_else(|| format!("步骤 {step_key} 没有产出，或者排在了当前步骤之后"))?;
            if let Some(Value::Array(rows)) = out.get("records") {
                return rows
                    .iter()
                    .map(|r| parse_uuid(r.get("id").cloned().unwrap_or(Value::Null), "目标记录"))
                    .collect();
            }
            match out.get("recordId") {
                Some(v) => Ok(vec![parse_uuid(v.clone(), "目标记录")?]),
                None => Err(format!(
                    "步骤 {step_key} 不是查询或新建记录，没有记录可更新"
                )),
            }
        }
    }
}

fn parse_uuid(v: Value, what: &str) -> Result<Uuid, String> {
    let s = match &v {
        Value::String(s) => s.trim().to_owned(),
        Value::Null => return Err(format!("{what}的值是空的")),
        other => other.to_string(),
    };
    Uuid::parse_str(&s).map_err(|_| format!("{what}的 ID 不是有效的记录 ID"))
}

/// 把一步要写的字段值里的模板换掉。字段已删除 → 这一步失败。
fn resolve_fields(
    ctx: &RunCtx<'_>,
    schema: &TableSchema,
    fields: &Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    let mut out = Map::with_capacity(fields.len());
    for (id, v) in fields {
        if schema.get_str(id).is_none() {
            return Err(format!("字段 {id} 已删除"));
        }
        out.insert(id.clone(), ctx.resolve(v)?);
    }
    Ok(out)
}

/// 模板换完是一个字符串就用它；是空就是空串；别的类型（数字、真假）按文字写。
fn resolve_text(ctx: &RunCtx<'_>, s: &str) -> Result<String, String> {
    let trimmed = s.trim();
    if let Some(path) = trimmed
        .strip_prefix("{{")
        .and_then(|s| s.strip_suffix("}}"))
        && !path.contains("{{")
        && !path.contains("}}")
    {
        let path = path.trim();
        if let Some(value) = ctx.lookup(path) {
            return Ok(ctx.display(path, &value));
        }
    }
    Ok(match ctx.resolve_string(s)? {
        Value::String(s) => s,
        Value::Null => String::new(),
        other => other.to_string(),
    })
}

/// HTTP 请求：10 秒超时、不跟 3xx、不重试；非 2xx 算失败，错误只写状态码。
/// 输出（给后面的模板用）= { status, body（前 8K 字符）, headers }；日志里只记 status。
async fn http_request(
    client: &reqwest::Client,
    ctx: &RunCtx<'_>,
    automation_id: Uuid,
    url: &str,
    method: &HttpMethod,
    headers: &Option<BTreeMap<String, String>>,
    body: &Option<String>,
) -> Result<(Value, Option<Value>), String> {
    let url = resolve_text(ctx, url)?;
    let method = reqwest::Method::from_bytes(method.as_str().as_bytes())
        .map_err(|e| format!("请求方法不对：{e}"))?;
    let mut req = client
        .request(method, &url)
        .header("x-mt-automation", automation_id.to_string());
    let mut has_content_type = false;
    for (k, v) in headers.iter().flatten() {
        if k.eq_ignore_ascii_case("content-type") {
            has_content_type = true;
        }
        let value = resolve_text(ctx, v)?;
        // 存的时候校验过名字和值；这里再失败就跳过这一个头
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            req = req.header(name, value);
        }
    }
    let body = match body {
        None => None,
        Some(b) => {
            // 整个值是一个占位符且换出来是对象 / 数组时按 JSON 发
            let text = match ctx.resolve_string(b)? {
                Value::String(s) => s,
                Value::Null => String::new(),
                other => other.to_string(),
            };
            Some(text).filter(|t| !t.is_empty())
        }
    };
    if let Some(text) = body {
        if !has_content_type {
            req = req.header(CONTENT_TYPE, "application/json");
        }
        req = req.body(text);
    }
    let resp = req.send().await.map_err(crate::describe)?;
    let status = resp.status().as_u16();
    let mut out_headers: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in resp.headers() {
        out_headers.insert(
            k.to_string(),
            String::from_utf8_lossy(v.as_bytes()).into_owned(),
        );
    }
    let bytes = resp.bytes().await.unwrap_or_default();
    if !(200..300).contains(&status) {
        return Err(format!("目标返回 {status}"));
    }
    let text = truncate_chars(&String::from_utf8_lossy(&bytes), MAX_HTTP_RESPONSE_CHARS);
    Ok((
        json!({ "status": status, "body": text, "headers": out_headers }),
        Some(json!({ "status": status })),
    ))
}

/// 相对日期提醒：按到点的那一天扫表里的记录，每条还没提醒过的排一次运行。
async fn fire_relative(pools: &Pools, due: &DueRelative, tz: Tz) -> Result<usize, AppError> {
    let a = automations::get_live(&pools.meta, due.automation_id).await?;
    let TriggerConfig::RelativeDate {
        field_id,
        days_before,
        ..
    } = a.trigger.config
    else {
        return Ok(0);
    };
    // 到点那一天，要提醒的是「到期日 = 这一天 + 提前天数」的记录
    let date = due.date + chrono::Duration::days(i64::from(days_before));
    let schema = tables::load_schema(&pools.meta, a.table_id).await?;
    let mut queued = 0usize;
    let mut cursor = None;
    for _ in 0..RELATIVE_PAGES {
        let (ids, next) =
            records_on_date(&pools.data, &schema, field_id, date, tz, cursor, PAGE).await?;
        for record_id in ids {
            if automations::enqueue_relative(&pools.meta, a.id, record_id, field_id, date, due.at)
                .await?
                .is_some()
            {
                queued += 1;
            }
        }
        match next {
            None => return Ok(queued),
            Some(n) => cursor = Some(n),
        }
    }
    tracing::warn!(
        automation = %a.id,
        "相对日期提醒这一轮扫到了上限，这一天剩下的记录没有排"
    );
    Ok(queued)
}

use mt_db::automations::records_on_date;

fn truncate_chars(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mt_core::field::NewField;
    use mt_core::query::{Conj, FilterRule};

    fn field(n: u8, name: &str, ty: FieldType) -> FieldDef {
        FieldDef::validate_new(NewField {
            table_id: Uuid::nil(),
            id: Uuid::from_u128(u128::from(n)),
            name: name.to_string(),
            ty,
            options: None,
            is_required: false,
            default_value: None,
            description: None,
            position: i64::from(n),
        })
        .unwrap()
    }

    fn group(rule: FilterRule) -> FilterGroup {
        FilterGroup {
            conj: Conj::And,
            children: vec![FilterNode::Rule(rule)],
        }
    }

    fn rule(n: u8, op: FilterOp, value: Value) -> FilterRule {
        FilterRule {
            field_id: Uuid::from_u128(u128::from(n)).to_string(),
            op,
            value: Some(value),
            value2: None,
        }
    }

    fn value_of(filter: &FilterGroup) -> &Value {
        let FilterNode::Rule(r) = &filter.children[0] else {
            panic!("expected rule");
        };
        r.value.as_ref().unwrap()
    }

    #[test]
    fn templated_filter_values_are_coerced_by_field_type() {
        let schema = TableSchema::new(
            Uuid::nil(),
            vec![
                field(1, "金额", FieldType::Number),
                field(2, "已付", FieldType::Checkbox),
                field(3, "状态", FieldType::SingleSelect),
                field(4, "日期", FieldType::Date),
            ],
        );
        // 数字：模板换出来是文本，按字段转成数字；in 列表用逗号拆开
        let mut g = group(rule(1, FilterOp::Gte, json!("100")));
        coerce_filter(&schema, &mut g).unwrap();
        assert_eq!(value_of(&g), &json!(100));
        let mut g = group(rule(1, FilterOp::In, json!("1, 2.5，-3")));
        coerce_filter(&schema, &mut g).unwrap();
        assert_eq!(value_of(&g), &json!([1, 2.5, -3]));
        let mut g = group(rule(1, FilterOp::Eq, json!("abc")));
        assert!(coerce_filter(&schema, &mut g).unwrap_err().contains("金额"));
        let mut g = group(rule(1, FilterOp::Eq, json!("  ")));
        assert!(
            coerce_filter(&schema, &mut g)
                .unwrap_err()
                .contains("筛选值为空")
        );
        // 勾选：是 / 否 文本转成布尔
        let mut g = group(rule(2, FilterOp::Eq, json!("是")));
        coerce_filter(&schema, &mut g).unwrap();
        assert_eq!(value_of(&g), &json!(true));
        let mut g = group(rule(2, FilterOp::Eq, json!("false")));
        coerce_filter(&schema, &mut g).unwrap();
        assert_eq!(value_of(&g), &json!(false));
        let mut g = group(rule(2, FilterOp::Eq, json!("也许")));
        assert!(coerce_filter(&schema, &mut g).is_err());
        // 选项、日期保持文本；选项列表按逗号拆
        let mut g = group(rule(3, FilterOp::In, json!("a, b")));
        coerce_filter(&schema, &mut g).unwrap();
        assert_eq!(value_of(&g), &json!(["a", "b"]));
        let mut g = group(rule(4, FilterOp::Gt, json!("2026-01-01")));
        coerce_filter(&schema, &mut g).unwrap();
        assert_eq!(value_of(&g), &json!("2026-01-01"));
        // 本来就是数字的不动
        let mut g = group(rule(1, FilterOp::Lt, json!(50)));
        coerce_filter(&schema, &mut g).unwrap();
        assert_eq!(value_of(&g), &json!(50));
    }
}
