//! 自动化（合同 docs/API-M3.md §4）与按钮点击（§5）。执行在 worker，
//! 这里只管配置、手动排队和运行日志。

use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap, HashSet};

use axum::{Json, extract::State, http::StatusCode};
use mt_core::automation::{
    Automation, AutomationInput, PatchAutomation, Run, RunCtx, RunStatus, StepConfig, TriggerType,
    TriggerValues,
};
use mt_core::error::{AppError, ErrorCode};
use mt_core::field::invalid;
use mt_core::history::{Cursor, parse_limit};
use mt_core::import_plan::{Operation, ProcessingStep};
use mt_core::record::TableSchema;
use mt_db::automations::{self, RunQuery};
use mt_db::{bases, records, tables};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::identity::{Ident, Identity};
use crate::live::meta_changed;
use mt_core::live::Entity;

use crate::{
    error::ApiError,
    extract::{Body, Id, Id2, Id3, LastText, Params},
    scope,
    state::AppState,
};

/// 运行日志一页最多多少条（默认 50）。
const MAX_RUN_LIMIT: u64 = 200;

pub(crate) async fn check_category_access(
    st: &AppState,
    ident: &Identity,
    base: Uuid,
    source: &mt_core::import_plan::CategorySource,
) -> Result<(), AppError> {
    for table in mt_flow::categories::source_tables(&st.pools, source).await? {
        if mt_db::tables::base_of(&st.pools.meta, table).await? != base {
            return Err(invalid("source", "分类来源表必须属于当前数据空间"));
        }
        if !scope::for_table(st, ident, table)
            .await
            .map_err(|e| e.0)?
            .is_all()
        {
            return Err(AppError::new(
                ErrorCode::Forbidden,
                "分类来源需要完整的表访问权限",
            ));
        }
    }
    Ok(())
}

/// 运行日志的一页（合同 §4.5）。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunPage {
    pub runs: Vec<Run>,
    pub next_cursor: Option<String>,
}

/// 手动跑的请求体：记录类 / 按钮触发器要带一条记录做上下文。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunInput {
    #[serde(default)]
    pub record_id: Option<Uuid>,
    #[serde(default)]
    pub import_id: Option<Uuid>,
    #[serde(default)]
    pub sheet: Option<usize>,
    #[serde(default)]
    pub bindings: Option<HashMap<String, String>>,
    #[serde(default)]
    pub create_linked_records: Option<HashMap<String, bool>>,
    /// 触发器声明的变量的值：{变量名: 值}
    #[serde(default)]
    pub vars: Option<HashMap<String, String>>,
}

/// 按触发器声明的变量整理运行输入：必填的要有值（默认值可顶），没声明的名字不收。
pub fn fill_vars(
    a: &Automation,
    vars: Option<HashMap<String, String>>,
) -> Result<HashMap<String, String>, ApiError> {
    Ok(automations::fill_vars(
        &a.trigger,
        vars.unwrap_or_default(),
    )?)
}

async fn check_model(st: &AppState, op: &Value) -> Result<(), AppError> {
    let id = op["connectionId"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| invalid("connectionId", "请选择模型连接"))?;
    if !mt_db::import_plans::models(&st.pools.meta)
        .await?
        .iter()
        .any(|m| m.id == id)
    {
        return Err(invalid("connectionId", "模型连接不存在"));
    }
    Ok(())
}

/// 数据节点会匹配和写入整批记录，限制范围的账号不能配置或执行它们。
pub(crate) async fn check_flow_access(
    st: &AppState,
    ident: &Identity,
    table: Uuid,
    record_trigger: bool,
    steps: &[Value],
) -> Result<(), AppError> {
    {
        fn templates(value: &Value, text_only: bool, out: &mut Vec<String>) {
            match value {
                Value::String(s) if s.contains("{{") => {
                    let trimmed = s.trim();
                    let whole = trimmed
                        .strip_prefix("{{")
                        .and_then(|s| s.strip_suffix("}}"))
                        .is_some_and(|s| !s.contains("{{") && !s.contains("}}"));
                    if text_only || !whole {
                        out.push(s.clone());
                    }
                }
                Value::Array(items) => items.iter().for_each(|v| templates(v, text_only, out)),
                Value::Object(items) => items.values().for_each(|v| templates(v, text_only, out)),
                _ => {}
            }
        }
        let mut text = Vec::new();
        let mut sources = HashSet::from([table]);
        for step in steps {
            templates(
                &step["config"],
                matches!(
                    step["type"].as_str(),
                    Some("send_notification" | "http_request")
                ),
                &mut text,
            );
            if step["type"] == "find_records"
                && let Some(id) = step["config"]["tableId"]
                    .as_str()
                    .and_then(|s| Uuid::parse_str(s).ok())
            {
                sources.insert(id);
            }
        }
        if !text.is_empty() {
            let text = text.join("\n");
            for source in sources {
                crate::webhooks::check_display_template_access(st, ident, source, Some(&text))
                    .await
                    .map_err(|e| e.0)?;
            }
        }
    }
    let flows: Vec<_> = steps
        .iter()
        .filter(|s| {
            matches!(
                s["type"].as_str(),
                Some(
                    "process_data"
                        | "filter_data"
                        | "drop_columns"
                        | "join_data"
                        | "deduplicate"
                        | "import_records"
                        | "ai_generate"
                )
            )
        })
        .collect();
    if flows.is_empty() {
        return Ok(());
    }
    let full = |sc: mt_core::scope::Scope| -> Result<(), AppError> {
        if sc.is_all() {
            Ok(())
        } else {
            Err(AppError::new(
                ErrorCode::Forbidden,
                "数据流程需要完整的表访问权限",
            ))
        }
    };
    let trigger_scope = scope::for_table(st, ident, table).await.map_err(|e| e.0)?;
    if flows.iter().any(|s| s["type"] == "ai_generate") {
        trigger_scope.check_export()?;
    }
    full(trigger_scope)?;
    let mut source_tables = HashSet::new();
    if record_trigger
        && steps
            .iter()
            .any(|s| s["config"]["input"] == "{{trigger.rows}}")
    {
        source_tables.insert(table);
    }
    for step in steps.iter().filter(|s| {
        s["type"] == "find_records"
            || (matches!(s["type"].as_str(), Some("join_data" | "deduplicate"))
                && !s["config"]["tableId"].is_null())
    }) {
        let id = step["config"]["tableId"]
            .as_str()
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| invalid("tableId", "请选择查询表"))?;
        full(scope::for_table(st, ident, id).await.map_err(|e| e.0)?)?;
        source_tables.insert(id);
    }
    // 数据节点将来源关联字段显示为目标记录主字段，需要目标表的完整权限。
    let mut checked = HashSet::new();
    for source in source_tables {
        let schema = tables::load_schema(&st.pools.meta, source).await?;
        for (linked, _, _) in schema.fields.iter().filter_map(|f| f.link_options()) {
            if checked.insert(linked) {
                full(scope::for_table(st, ident, linked).await.map_err(|e| e.0)?)?;
            }
        }
        for (target, _) in schema
            .fields
            .iter()
            .filter_map(|f| mt_core::export::lookup_target(&schema, f))
        {
            if checked.insert(target) {
                full(scope::for_table(st, ident, target).await.map_err(|e| e.0)?)?;
            }
        }
    }
    for step in flows {
        if step["type"] == "ai_generate" {
            check_model(st, &step["config"]).await?;
        }
        if step["type"] == "process_data" {
            let config = step["config"].as_object().cloned().unwrap_or_default();
            for op in mt_core::automation::config_operations(&config) {
                if let Some(raw) = op.get("source").filter(|v| !v.is_null()) {
                    let source = serde_json::from_value(raw.clone())
                        .map_err(|_| invalid("source", "分类来源格式不正确"))?;
                    let base = mt_db::tables::base_of(&st.pools.meta, table).await?;
                    check_category_access(st, ident, base, &source).await?;
                }
                if op["type"] == "llm" {
                    check_model(st, op).await?;
                }
            }
        }
        if step["type"] != "import_records" {
            continue;
        }
        let plan: mt_core::import_plan::PlanConfig =
            serde_json::from_value(step["config"]["plan"].clone())
                .map_err(|_| invalid("plan", "导入配置不合法"))?;
        full(
            scope::for_table(st, ident, plan.table_id)
                .await
                .map_err(|e| e.0)?,
        )?;
        let schema = mt_db::tables::load_schema(&st.pools.meta, plan.table_id).await?;
        for m in &plan.mappings {
            if let Some((linked, _, _)) = schema.get(m.field_id).and_then(|f| f.link_options()) {
                full(scope::for_table(st, ident, linked).await.map_err(|e| e.0)?)?;
            }
        }
    }
    Ok(())
}

fn input_has_record_trigger(trigger: &Value) -> bool {
    trigger["type"]
        .as_str()
        .and_then(TriggerType::parse)
        .is_some_and(TriggerType::needs_record)
}

/// 从节点引用推导需要的文件列，排除上游生成的字段。
/// 用到但上游没有的列要从文件绑定
fn need(required: &mut BTreeSet<String>, produced: &HashSet<String>, key: &str) {
    if !key.is_empty() && !produced.contains(key) {
        required.insert(key.to_owned());
    }
}

fn file_sources(steps: &[mt_core::automation::Step]) -> BTreeSet<String> {
    use mt_core::automation::StepConfig;
    use mt_core::import_plan::{Operation, ProcessingStep};
    let mut available: HashMap<String, HashSet<String>> =
        HashMap::from([("{{trigger.rows}}".into(), HashSet::new())]);
    let mut required = BTreeSet::new();
    for step in steps {
        let (input, operations, plan) = match &step.config {
            StepConfig::ProcessData { input, operations } => (input, operations.as_slice(), None),
            StepConfig::ImportRecords { input, plan } => {
                (input, &[] as &[ProcessingStep], Some(plan))
            }
            StepConfig::JoinData(m) | StepConfig::Deduplicate(m) => {
                (&m.input, &[] as &[ProcessingStep], None)
            }
            StepConfig::FilterData { input, .. } | StepConfig::DropColumns { input, .. } => {
                (input, &[] as &[ProcessingStep], None)
            }
            _ => continue,
        };
        let Some(mut produced) = available.get(input).cloned() else {
            continue;
        };
        if let StepConfig::JoinData(m) | StepConfig::Deduplicate(m) = &step.config {
            for k in m.inputs() {
                need(&mut required, &produced, &k);
            }
            produced.extend(m.mappings.iter().map(|x| x.output.clone()));
        }
        if let StepConfig::FilterData { conditions, .. } = &step.config {
            for field in conditions.fields() {
                need(&mut required, &produced, &field);
            }
        }
        // 同一节点里的操作按顺序执行：前一个的输出列算后一个的可用列
        for op in operations {
            let mut used = Vec::new();
            if let Some(when) = &op.when {
                used.extend(when.fields());
            }
            match &op.operation {
                Operation::Transform { input, .. } | Operation::Llm { input, .. } => {
                    used.extend(input.iter().cloned());
                }
                Operation::Rules { rules, .. } => {
                    for rule in rules {
                        used.extend(rule.conditions.fields());
                    }
                }
            }
            for key in &used {
                need(&mut required, &produced, key);
            }
            produced.insert(op.operation.output().to_owned());
            if let Operation::Llm {
                source:
                    Some(mt_core::import_plan::CategorySource::LinkedRecords { parent_outputs, .. }),
                ..
            } = &op.operation
            {
                produced.extend(parent_outputs.iter().cloned());
            }
        }
        if let Some(plan) = plan {
            for mapping in &plan.mappings {
                need(&mut required, &produced, &mapping.source);
            }
        }
        if let StepConfig::DropColumns { columns, .. } = &step.config {
            for column in columns {
                produced.remove(column);
            }
        }
        available.insert(format!("{{{{steps.{}.rows}}}}", step.key), produced);
    }
    required
}

pub async fn list(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(base_id): Id,
) -> Result<Json<Value>, ApiError> {
    bases::get(&st.pools.meta, base_id).await?;
    if !scope::for_base(&st, &ident, base_id).await?.is_all() {
        return Ok(Json(json!({"items":[]})));
    }
    let items = automations::list(&st.pools.meta, base_id).await?;
    Ok(Json(json!({ "items": items })))
}

pub async fn create(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(base_id): Id,
    Body(input): Body<AutomationInput>,
) -> Result<(StatusCode, Json<Automation>), ApiError> {
    check_flow_access(
        &st,
        &ident,
        input.table_id,
        input_has_record_trigger(&input.trigger),
        &input.steps,
    )
    .await?;
    let a = automations::create(
        &st.pools.meta,
        base_id,
        ident.user_id,
        input,
        st.webhook_allow_private(),
    )
    .await?;
    meta_changed(&st, &ident, Entity::Automation, "create", a.id).await;
    Ok((StatusCode::CREATED, Json(a)))
}

pub async fn get_one(State(st): State<AppState>, Id(id): Id) -> Result<Json<Automation>, ApiError> {
    Ok(Json(automations::get(&st.pools.meta, id).await?))
}

/// 整体替换编辑中的版本：首次发布前直接改，发布后进草稿。
pub async fn replace(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(input): Body<AutomationInput>,
) -> Result<Json<Automation>, ApiError> {
    check_flow_access(
        &st,
        &ident,
        input.table_id,
        input_has_record_trigger(&input.trigger),
        &input.steps,
    )
    .await?;
    let a = automations::replace(
        &st.pools.meta,
        id,
        input,
        st.webhook_allow_private(),
        st.default_tz(),
    )
    .await?;
    meta_changed(&st, &ident, Entity::Automation, "update", a.id).await;
    Ok(Json(a))
}

pub async fn patch(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(input): Body<PatchAutomation>,
) -> Result<Json<Automation>, ApiError> {
    let a = automations::patch(&st.pools.meta, id, input, st.default_tz()).await?;
    meta_changed(&st, &ident, Entity::Automation, "update", a.id).await;
    Ok(Json(a))
}

pub async fn publish(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<Json<Automation>, ApiError> {
    let a = automations::publish(&st.pools.meta, id, st.default_tz()).await?;
    meta_changed(&st, &ident, Entity::Automation, "update", a.id).await;
    Ok(Json(a))
}

pub async fn delete_draft(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<Json<Automation>, ApiError> {
    let a = automations::delete_draft(&st.pools.meta, id).await?;
    meta_changed(&st, &ident, Entity::Automation, "update", a.id).await;
    Ok(Json(a))
}

pub async fn delete(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    automations::delete(&st.pools.meta, id).await?;
    meta_changed(&st, &ident, Entity::Automation, "delete", id).await;
    Ok(StatusCode::NO_CONTENT)
}

/// 手动跑一次：要已发布（停用的也能跑）；记录类触发器带的记录要在上下文表里。
pub async fn run(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(mut input): Body<RunInput>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let a = automations::get_live(&st.pools.meta, id).await?;
    check_flow_access(
        &st,
        &ident,
        a.table_id,
        a.trigger.kind().needs_record(),
        &a.steps.iter().map(|s| s.to_value()).collect::<Vec<_>>(),
    )
    .await?;
    let vars = fill_vars(&a, input.vars.take())?;
    if a.trigger.kind() == TriggerType::FileUploaded {
        if input.record_id.is_some() {
            return Err(ApiError(invalid("recordId", "文件触发器不需要记录")));
        }
        let job_id = input
            .import_id
            .ok_or_else(|| ApiError(invalid("importId", "请上传文件")))?;
        let job = mt_db::jobs::get(&st.pools.meta, job_id).await?;
        if job.base_id != Some(a.base_id)
            || job.requested_by != ident.user_id
            || job.kind != "import"
            || job.status != "analyzed"
            || mt_db::imports::source_expired(&job)
        {
            return Err(ApiError(invalid("importId", "上传任务不可用")));
        }
        let key = job
            .storage_key
            .as_ref()
            .ok_or_else(|| ApiError(invalid("importId", "文件已过期")))?;
        let bytes = st
            .storage()
            .get(key)
            .await?
            .ok_or_else(|| ApiError(invalid("importId", "文件已过期")))?;
        let opened = mt_db::imports::open_source(&job, bytes, st.import_limits().max_rows).await?;
        let sheet = input
            .sheet
            .ok_or_else(|| ApiError(invalid("sheet", "请选择工作表")))?;
        let sheet_name = opened
            .names()
            .into_iter()
            .find(|(i, _)| *i == sheet)
            .map(|(_, n)| n)
            .ok_or_else(|| ApiError(invalid("sheet", "工作表不存在")))?;
        let mut lines = opened.rows(sheet)?;
        let header = lines
            .next()
            .ok_or_else(|| ApiError(invalid("sheet", "工作表为空")))??;
        let names = mt_core::import::clean_headers(&header.cells);
        if names.iter().collect::<std::collections::HashSet<_>>().len() != names.len() {
            return Err(ApiError(invalid("file", "表头重复，请修改后上传")));
        }
        let bindings = input.bindings.unwrap_or_default();
        if bindings
            .iter()
            .any(|(alias, column)| alias.trim().is_empty() || !names.contains(column))
        {
            return Err(ApiError(invalid("bindings", "文件列绑定无效")));
        }
        let missing: Vec<_> = file_sources(&a.steps)
            .into_iter()
            .filter(|key| !bindings.contains_key(key) && !names.contains(key))
            .collect();
        if !missing.is_empty() {
            return Err(ApiError(invalid(
                "bindings",
                format!("请绑定文件列：{}", missing.join("、")),
            )));
        }
        let link_options = input.create_linked_records.unwrap_or_default();
        if link_options.keys().any(|key| {
            !a.steps.iter().any(|s| {
                s.key == *key
                    && matches!(
                        s.config,
                        mt_core::automation::StepConfig::ImportRecords { .. }
                    )
            })
        }) {
            return Err(ApiError(invalid("createLinkedRecords", "导入节点不存在")));
        }
        let mut rows = Vec::new();
        for line in lines {
            if rows.len() >= 20_000 {
                return Err(ApiError(invalid("file", "最多处理 20000 行")));
            }
            let line = line?;
            let mut cells: serde_json::Map<_, _> = names
                .iter()
                .enumerate()
                .map(|(i, k)| {
                    (
                        k.clone(),
                        json!(
                            line.cells
                                .get(i)
                                .and_then(|v| v.clone())
                                .unwrap_or_default()
                        ),
                    )
                })
                .collect();
            for (alias, column) in &bindings {
                let i = names.iter().position(|n| n == column).expect("已校验列名");
                cells.insert(
                    alias.clone(),
                    json!(
                        line.cells
                            .get(i)
                            .and_then(|v| v.clone())
                            .unwrap_or_default()
                    ),
                );
            }
            rows.push(Value::Object(cells));
        }
        if rows.is_empty() {
            return Err(ApiError(invalid("file", "工作表没有数据行")));
        }
        let run_id = automations::enqueue_file(&st.pools.meta, id, ident.user_id, job_id,
            json!({"fileName":job.file_name,"sheetName":sheet_name,"rows":rows,"createLinkedRecords":link_options,"vars":vars})).await?;
        if let Err(e) =
            mt_db::imports::cleanup_discarded(&st.pools, st.storage().as_ref(), job_id).await
        {
            tracing::warn!(error=%e, "文件输入临时文件清理失败");
        }
        return Ok((StatusCode::ACCEPTED, Json(json!({"runId":run_id}))));
    }
    if input.import_id.is_some()
        || input.sheet.is_some()
        || input.bindings.is_some()
        || input.create_linked_records.is_some()
    {
        return Err(ApiError(invalid("importId", "当前触发器不接受文件")));
    }
    if let Some(rid) = input.record_id
        && a.trigger.kind().needs_record()
        && a.published_at.is_some()
    {
        let schema = records::schema_of(&st.pools.meta, rid).await?;
        let sc = scope::for_record(&st, &ident, rid).await?;
        records::get_in(&st.pools.data, &schema, rid, &sc, st.default_tz()).await?;
    }
    let run_id = automations::enqueue_manual_with_vars(
        &st.pools.meta,
        id,
        input.record_id,
        ident.user_id,
        vars,
    )
    .await?;
    Ok((StatusCode::ACCEPTED, Json(json!({ "runId": run_id }))))
}

/// 只返回暂停节点的预览，其他节点的上下文不对外暴露。
pub async fn flow_preview(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Id2(run_id): Id2,
    Params(params): Params,
) -> Result<Json<Value>, ApiError> {
    let ctx = review_context(&st, &ident, id, run_id).await?;
    let ReviewContext { auto, state, .. } = &ctx;
    let step = &auto.steps[ctx.step];
    let mt_core::automation::StepConfig::ImportRecords { plan, .. } = &step.config else {
        return Err(ApiError(invalid("runId", "导入节点已变化")));
    };
    let after = params
        .get("after")
        .map(|s| s.parse::<usize>())
        .transpose()
        .map_err(|_| ApiError(invalid("after", "行号无效")))?
        .unwrap_or(0);
    // 搜索和状态筛选都在整份预览上做，翻页不会漏行；counts 始终是整份的，matched 是筛完还剩几行
    let q = params
        .get("q")
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let status = params.get("status").filter(|s| *s != "all");
    let rows = state["rows"]
        .as_array()
        .ok_or_else(|| ApiError(invalid("runId", "预览不存在")))?;
    let mut counts = HashMap::<String, usize>::new();
    let mut write_counts = HashMap::<String, usize>::new();
    for row in rows {
        if row["status"] == "ready" {
            *write_counts
                .entry(row["action"].as_str().unwrap_or("unknown").to_owned())
                .or_default() += 1;
        }
        *counts
            .entry(row["status"].as_str().unwrap_or("unknown").to_owned())
            .or_default() += 1;
    }
    // 搜索时包含关联记录的显示名称，未搜索时只为当前页读取名称。
    let search_labels = if q.is_some() {
        let refs: Vec<_> = rows.iter().collect();
        Some(source_link_labels(&st, auto, ctx.step, &refs).await?)
    } else {
        None
    };
    let matched: Vec<&Value> = rows
        .iter()
        .filter(|r| status.is_none_or(|s| r["status"] == s.as_str()))
        .filter(|r| {
            q.as_ref().is_none_or(|q| {
                flow_row_text(r).contains(q)
                    || search_labels.as_ref().is_some_and(|labels| {
                        display_source_cells(r, labels)
                            .values()
                            .any(|v| v.to_lowercase().contains(q))
                    })
            })
        })
        .collect();
    // 核对页按目标字段列出来：字段名 + 来自哪一列，值就是处理完要写进去的内容
    let schema = tables::load_schema(&st.pools.meta, plan.table_id).await?;
    // 单选 / 多选列带上可选的选项名：核对页用下拉选，不用手打（手打了不在列表里的会被转换拦下）
    let columns: Vec<Value> = plan
        .mappings
        .iter()
        .map(|m| {
            let field = schema.get(m.field_id);
            let options: Vec<&str> = field
                .map(|f| f.choices().iter().map(|c| c.name.as_str()).collect())
                .unwrap_or_default();
            json!({
                "fieldId": m.field_id,
                "name": field.map(|f| f.name.clone()).unwrap_or_else(|| m.field_id.to_string()),
                "source": m.source,
                "type": field.map(|f| json!(f.ty)).unwrap_or(Value::Null),
                "options": options,
            })
        })
        .collect();
    let remaining: Vec<_> = matched
        .iter()
        .filter(|r| r["number"].as_u64().unwrap_or(0) > after as u64)
        .collect();
    let page_rows: Vec<&Value> = remaining.iter().take(100).map(|r| **r).collect();
    let labels = before_link_labels(&st, &schema, plan, &page_rows).await?;
    let source_labels = match search_labels {
        Some(labels) => labels,
        None => source_link_labels(&st, auto, ctx.step, &page_rows).await?,
    };
    let page: Vec<_> = page_rows
        .iter()
        .map(|r| {
            preview_row(
                r,
                &schema,
                plan,
                &labels,
                &source_labels,
                row_retryable(auto, r),
            )
        })
        .collect();
    let next = if remaining.len() > 100 {
        page.last().and_then(|r| r["number"].as_u64())
    } else {
        None
    };
    Ok(Json(
        json!({"stepKey":step.key,"stepName":step.name,"tableId":plan.table_id,"columns":columns,"rows":page,"counts":counts,"writeCounts":write_counts,"next":next,
        "matched":matched.len(),"canUpdate":!plan.update_fields.is_empty(),"previousVersion":ctx.previous_version}),
    ))
}

/// 搜索能匹配到的文字：要写入的值、源数据里的字符串、跳过 / 待核对的原因
fn flow_row_text(row: &Value) -> String {
    fn collect(v: &Value, out: &mut String) {
        match v {
            Value::String(s) => {
                out.push_str(s);
                out.push('\n');
            }
            Value::Number(_) | Value::Bool(_) => {
                out.push_str(&v.to_string());
                out.push('\n');
            }
            Value::Array(items) => items.iter().for_each(|v| collect(v, out)),
            Value::Object(map) => map.values().for_each(|v| collect(v, out)),
            _ => {}
        }
    }
    let mut text = String::new();
    collect(&row["cells"], &mut text);
    collect(&row["data"], &mut text);
    collect(&row["reason"], &mut text);
    text.to_lowercase()
}

/// 核对页各接口均按原运行版本定位导入节点，并复查当前访问权限。
/// payload / state 是 flow_input 的两半，写回时要拿 state 做比较。
struct ReviewContext {
    run: Run,
    previous_version: bool,
    auto: Automation,
    payload: Value,
    state: Value,
    /// 暂停在的步骤下标
    step: usize,
}

async fn review_context(
    st: &AppState,
    ident: &Identity,
    id: Uuid,
    run_id: Uuid,
) -> Result<ReviewContext, ApiError> {
    let run = automations::get_run(&st.pools.meta, id, run_id).await?;
    if run.status != RunStatus::Review {
        return Err(ApiError(invalid("runId", "运行不在待确认状态")));
    }
    let mut auto = automations::get_live(&st.pools.meta, id).await?;
    let (payload, state) = automations::flow_input(&st.pools.meta, run_id).await?;
    let state = state.ok_or_else(|| ApiError(invalid("runId", "预览不存在")))?;
    let previous_version = automations::restore_flow_definition(&mut auto, &state["definition"])?;
    check_flow_access(
        st,
        ident,
        auto.table_id,
        auto.trigger.kind().needs_record(),
        &auto.steps.iter().map(|s| s.to_value()).collect::<Vec<_>>(),
    )
    .await?;
    let step = state["index"].as_u64().unwrap_or(u64::MAX) as usize;
    if !matches!(
        auto.steps.get(step).map(|s| &s.config),
        Some(mt_core::automation::StepConfig::ImportRecords { .. })
    ) {
        return Err(ApiError(invalid("runId", "导入节点已变化")));
    }
    Ok(ReviewContext {
        run,
        previous_version,
        auto,
        payload,
        state,
        step,
    })
}

impl ReviewContext {
    fn plan(&self) -> &mt_core::import_plan::PlanConfig {
        match &self.auto.steps[self.step].config {
            mt_core::automation::StepConfig::ImportRecords { plan, .. } => plan,
            _ => unreachable!("review_context 已校验是导入节点"),
        }
    }

    /// 按用户在核对页选的写入方式改写方案；createLinkedRecords 沿用运行时的选择
    fn choice(&self, action: &str) -> Result<mt_core::import_plan::PlanConfig, ApiError> {
        let mut choice = self.plan().clone();
        if let Some(v) = self
            .payload
            .get("createLinkedRecords")
            .and_then(|v| v.get(&self.auto.steps[self.step].key))
            .and_then(Value::as_bool)
        {
            choice.create_linked_records = v;
        }
        match action {
            "create" => {
                choice.on_missing = mt_core::import_plan::MissingAction::Create;
                choice.on_match = mt_core::import_plan::MatchAction::Review;
            }
            "update" if !choice.update_fields.is_empty() => {
                choice.on_missing = mt_core::import_plan::MissingAction::Review;
                choice.on_match = mt_core::import_plan::MatchAction::Update;
            }
            _ => return Err(ApiError(invalid("action", "请选择新增或允许字段的更新"))),
        }
        Ok(choice)
    }

    /// 写回后的行给页面看的形状
    async fn shown(
        &self,
        st: &AppState,
        rows: &[mt_flow::data::FlowRow],
    ) -> Result<Vec<Value>, ApiError> {
        let plan = self.plan();
        let schema = tables::load_schema(&st.pools.meta, plan.table_id).await?;
        let values: Vec<_> = rows.iter().map(|r| json!(r)).collect();
        let refs: Vec<_> = values.iter().collect();
        let labels = before_link_labels(st, &schema, plan, &refs).await?;
        let source_labels = source_link_labels(st, &self.auto, self.step, &refs).await?;
        Ok(values
            .iter()
            .map(|value| {
                preview_row(
                    value,
                    &schema,
                    plan,
                    &labels,
                    &source_labels,
                    row_retryable(&self.auto, value),
                )
            })
            .collect())
    }
}

type SourceLabels = HashMap<String, HashMap<Uuid, String>>;

fn link_ids(text: &str) -> Option<Vec<Uuid>> {
    text.split(',')
        .map(|s| Uuid::parse_str(s.trim()).ok())
        .collect()
}

/// 沿行数据输入回溯来源表，跳过处理中已覆盖或删除的列。
async fn source_link_labels(
    st: &AppState,
    auto: &Automation,
    step: usize,
    rows: &[&Value],
) -> Result<SourceLabels, ApiError> {
    let Some(StepConfig::ImportRecords { input, .. }) = auto.steps.get(step).map(|s| &s.config)
    else {
        return Ok(HashMap::new());
    };
    let mut input = input.as_str();
    let mut excluded = HashSet::new();
    let mut visited = HashSet::new();
    let table = loop {
        if input == "{{trigger.rows}}" {
            if !auto.trigger.kind().needs_record() {
                return Ok(HashMap::new());
            }
            break auto.table_id;
        }
        let Some(key) = input
            .strip_prefix("{{steps.")
            .and_then(|s| s.strip_suffix(".rows}}"))
        else {
            return Ok(HashMap::new());
        };
        if !visited.insert(key) {
            return Ok(HashMap::new());
        }
        let Some(node) = auto.steps.iter().find(|s| s.key == key) else {
            return Ok(HashMap::new());
        };
        match &node.config {
            StepConfig::FindRecords { table_id, .. } => break *table_id,
            StepConfig::ProcessData {
                input: previous,
                operations,
            } => {
                for op in operations {
                    excluded.insert(op.operation.output().to_owned());
                    if let Operation::Llm {
                        source:
                            Some(mt_core::import_plan::CategorySource::LinkedRecords {
                                parent_outputs,
                                ..
                            }),
                        ..
                    } = &op.operation
                    {
                        excluded.extend(parent_outputs.iter().cloned());
                    }
                }
                input = previous;
            }
            StepConfig::JoinData(m) | StepConfig::Deduplicate(m) => {
                excluded.extend(m.mappings.iter().map(|x| x.output.clone()));
                input = &m.input;
            }
            StepConfig::DropColumns {
                input: previous,
                columns,
            } => {
                excluded.extend(columns.iter().cloned());
                input = previous;
            }
            StepConfig::FilterData {
                input: previous, ..
            }
            | StepConfig::ImportRecords {
                input: previous, ..
            } => input = previous,
            _ => return Ok(HashMap::new()),
        }
    };
    let schema = tables::load_schema(&st.pools.meta, table).await?;
    let mut labels = HashMap::new();
    for field in schema.fields.iter().filter(|f| !excluded.contains(&f.name)) {
        let Some((target, _, _)) = field.link_options() else {
            continue;
        };
        let mut ids: Vec<_> = rows
            .iter()
            .filter_map(|r| {
                r["cells"]
                    .get(&field.name)
                    .and_then(Value::as_str)
                    .and_then(link_ids)
            })
            .flatten()
            .collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            continue;
        }
        let target = tables::load_schema(&st.pools.meta, target).await?;
        let found = mt_db::links::record_labels(
            &st.pools.data,
            &target,
            &mt_core::scope::Scope::all(),
            &ids,
            st.default_tz(),
        )
        .await?;
        labels.insert(field.name.clone(), found.into_iter().collect());
    }
    Ok(labels)
}

/// 保留原始单元格用于提交，只为能找到名称的关联生成显示值。
fn display_source_cells(row: &Value, labels: &SourceLabels) -> HashMap<String, String> {
    let mut display = HashMap::new();
    for (column, names) in labels {
        let Some(ids) = row["cells"]
            .get(column)
            .and_then(Value::as_str)
            .and_then(link_ids)
        else {
            continue;
        };
        if !ids.is_empty() {
            let text = ids
                .iter()
                .map(|id| {
                    names
                        .get(id)
                        .filter(|name| !name.is_empty())
                        .cloned()
                        .unwrap_or_else(|| "记录不可用".to_string())
                })
                .collect::<Vec<_>>()
                .join(", ");
            if row["cells"].get(column).and_then(Value::as_str) != Some(text.as_str()) {
                display.insert(column.clone(), text);
            }
        }
    }
    display
}

/// 更新行的原值可能是关联记录 ID。按目标表主字段批量读取显示文本。
async fn before_link_labels(
    st: &AppState,
    schema: &TableSchema,
    plan: &mt_core::import_plan::PlanConfig,
    rows: &[&Value],
) -> Result<HashMap<Uuid, HashMap<Uuid, String>>, ApiError> {
    let mut labels = HashMap::new();
    for mapping in &plan.mappings {
        let Some(field) = schema.get(mapping.field_id) else {
            continue;
        };
        let Some((target, _, _)) = field.link_options() else {
            continue;
        };
        let mut ids: Vec<_> = rows
            .iter()
            .filter_map(|r| {
                r["before"]
                    .get(field.id.to_string())
                    .and_then(Value::as_array)
            })
            .flatten()
            .filter_map(|v| v.as_str().and_then(|s| Uuid::parse_str(s).ok()))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            continue;
        }
        let target = tables::load_schema(&st.pools.meta, target).await?;
        let found = mt_db::links::record_labels(
            &st.pools.data,
            &target,
            &mt_core::scope::Scope::all(),
            &ids,
            st.default_tz(),
        )
        .await?;
        labels.insert(field.id, found.into_iter().collect());
    }
    Ok(labels)
}

/// 核对页的一行能否重试：出问题的是模型分类操作，再调一次模型可能就有结果了。
fn row_retryable(auto: &Automation, row: &Value) -> bool {
    mt_flow::data::RowIssue::from_value(&row["issue"])
        .is_some_and(|issue| retry_target(auto, &issue).is_some())
}

/// 核对页接口里的一行：只给页面要用的字段。
/// before 是匹配到的那条记录现在的值，按源列名转成显示文本——更新行拿来对照「原值」。
fn preview_row(
    row: &Value,
    schema: &TableSchema,
    plan: &mt_core::import_plan::PlanConfig,
    labels: &HashMap<Uuid, HashMap<Uuid, String>>,
    source_labels: &SourceLabels,
    retryable: bool,
) -> Value {
    let mut before = serde_json::Map::new();
    if let Some(current) = row["before"].as_object() {
        for m in &plan.mappings {
            if let (Some(field), Some(value)) =
                (schema.get(m.field_id), current.get(&m.field_id.to_string()))
            {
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
                        .join(", "),
                    _ => mt_core::export::cell(field, value).text(),
                };
                before.insert(m.source.clone(), json!(text));
            }
        }
    }
    json!({
        "number":row["number"],"cells":row["cells"],"data":row["data"],"action":row["action"],
        "displayCells":display_source_cells(row, source_labels),
        "status":row["status"],"reason":row["reason"],"issue":row["issue"],"plannedLinks":row["plannedLinks"],
        "retryable":retryable,"before":before,
        "canUnskip":row["status"] == "skip" && row["restore"].is_object()
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FlowRowInput {
    cells: mt_core::import_plan::Cells,
    action: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FlowRowsInput {
    rows: Vec<FlowRow>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FlowRow {
    number: usize,
    #[serde(flatten)]
    input: FlowRowInput,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FlowSkipInput {
    numbers: Vec<usize>,
}

fn flow_row_number(number: usize) -> Result<usize, ApiError> {
    if number == 0 || number > 20_000 {
        return Err(ApiError(invalid("number", "行号无效")));
    }
    Ok(number)
}

pub async fn edit_flow_row(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Id2(run_id): Id2,
    LastText(number): LastText,
    Body(input): Body<FlowRowInput>,
) -> Result<Json<Value>, ApiError> {
    let number = number
        .parse::<usize>()
        .map_err(|_| ApiError(invalid("number", "行号无效")))?;
    flow_row_number(number)?;
    let ctx = review_context(&st, &ident, id, run_id).await?;
    let shown = edit_flow_rows(&st, &ctx, run_id, vec![(number, input)]).await?;
    Ok(Json(shown.into_iter().next().unwrap_or(Value::Null)))
}

/// 核对页批量保存（多行设成同一个值）。整批要么都保存，要么一行都不动。
pub async fn edit_flow_rows_handler(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Id2(run_id): Id2,
    Body(input): Body<FlowRowsInput>,
) -> Result<Json<Value>, ApiError> {
    if input.rows.is_empty() || input.rows.len() > 200 {
        return Err(ApiError(invalid("rows", "一次最多保存 200 行")));
    }
    if input
        .rows
        .iter()
        .any(|r| r.number == 0 || r.number > 20_000)
    {
        return Err(ApiError(invalid("rows", "行号无效")));
    }
    let mut numbers = HashSet::new();
    if input.rows.iter().any(|r| !numbers.insert(r.number)) {
        return Err(ApiError(invalid("rows", "行号不能重复")));
    }
    let ctx = review_context(&st, &ident, id, run_id).await?;
    let edits = input
        .rows
        .into_iter()
        .map(|r| (r.number, r.input))
        .collect();
    let shown = edit_flow_rows(&st, &ctx, run_id, edits).await?;
    Ok(Json(json!({ "rows": shown })))
}

/// 核对页保存一批行（单行编辑也是走这里，只有一行）。
/// 每一行都按所选写入方式重新算一遍，全部通过后一次性写回（后端按整个预览做比较，不会盖掉别处的改动）。
/// 批内行之间的匹配键冲突也能查出来：通过的行先放进 old，后面的行和它比。
async fn edit_flow_rows(
    st: &AppState,
    ctx: &ReviewContext,
    run_id: Uuid,
    edits: Vec<(usize, FlowRowInput)>,
) -> Result<Vec<Value>, ApiError> {
    let plan = ctx.plan();
    let mut old: Vec<mt_flow::data::FlowRow> = serde_json::from_value(ctx.state["rows"].clone())
        .map_err(|_| ApiError(invalid("runId", "预览损坏")))?;
    // 同一种写入方式的行一起算，少查几次库
    let mut groups: Vec<(&str, mt_core::import_plan::PlanConfig, Vec<usize>)> = Vec::new();
    for (i, (_, input)) in edits.iter().enumerate() {
        let choice = ctx.choice(&input.action)?;
        match groups.iter_mut().find(|(a, _, _)| *a == input.action) {
            Some((_, _, positions)) => positions.push(i),
            None => groups.push((input.action.as_str(), choice, vec![i])),
        }
    }
    let mut computed: Vec<Option<mt_flow::data::FlowRow>> = vec![None; edits.len()];
    for (_, choice, positions) in &groups {
        let cells: Vec<Value> = positions.iter().map(|i| json!(edits[*i].1.cells)).collect();
        let rows =
            mt_flow::data::preview(&st.pools, Value::Array(cells), choice, st.default_tz()).await?;
        if rows.len() != positions.len() {
            return Err(ApiError(invalid("rows", "行数据为空")));
        }
        for (pos, row) in positions.iter().zip(rows) {
            computed[*pos] = Some(row);
        }
    }
    // 单行编辑时错误直接说；批量时前面带行号
    let many = edits.len() > 1;
    let fail = |field: &str, number: usize, msg: String| {
        ApiError(invalid(
            field,
            if many {
                format!("第 {number} 行：{msg}")
            } else {
                msg
            },
        ))
    };
    let mut accepted: Vec<(usize, mt_flow::data::FlowRow)> = Vec::new();
    let mut corrected: Vec<(usize, String, String)> = Vec::new();
    for ((number, input), row) in edits.iter().zip(computed) {
        let number = *number;
        let Some(mut row) = row else {
            return Err(fail("rows", number, "行数据为空".to_owned()));
        };
        let Some(pos) = old
            .iter()
            .position(|r| r.number == number && matches!(r.status.as_str(), "ready" | "review"))
        else {
            return Err(fail("rows", number, "该行无法编辑".to_owned()));
        };
        row.number = number;
        // 说清楚是哪里不对：转换失败带字段名（「分类：没有这个选项：xx」）、文件内匹配键重复都原样给；
        // 「已匹配 / 未匹配，请核对」是按所选写入方式改写方案后的套话，换成告诉用户能怎么办
        if row.status != "ready" || row.action != input.action {
            let message = match row.reason.as_deref() {
                Some(r) if r != "已匹配，请核对" && r != "未匹配，请核对" => {
                    r.to_owned()
                }
                _ if input.action == "create" => {
                    "这行匹配到了已有记录，不能再按新增写入；可改选「更新匹配记录」或跳过"
                        .to_owned()
                }
                _ => "这行没有匹配到记录，没有可更新的对象；可改选「新增」或跳过".to_owned(),
            };
            return Err(fail("cells", number, message));
        }
        // 和文件里其他行的匹配键比较；已通过的批内行先换进 old，这样两行改成同一个键也能查出来
        if mt_flow::data::conflicts(plan, &row, &old) {
            return Err(fail(
                "cells",
                number,
                "和文件里另一行的匹配键相同，不能都写入；请合并或跳过其中一行".to_owned(),
            ));
        }
        // 用户改了哪些格子：模型给的类别被改 = 一条纠正标签，保存后回写 llm_call（方案 §3.5）
        corrected.extend(
            input
                .cells
                .iter()
                .filter(|(k, v)| old[pos].cells.get(*k) != Some(*v))
                .map(|(k, v)| (number, k.clone(), v.clone())),
        );
        old[pos] = row.clone();
        accepted.push((number, row));
    }
    let values: Vec<(usize, Value)> = accepted.iter().map(|(n, r)| (*n, json!(r))).collect();
    automations::replace_flow_rows(
        &st.pools.meta,
        ctx.auto.id,
        run_id,
        ctx.state.clone(),
        &values,
    )
    .await?;
    let shown = ctx
        .shown(
            st,
            &accepted.iter().map(|(_, r)| r.clone()).collect::<Vec<_>>(),
        )
        .await?;
    // 回写只针对这一 run / 行 / 列的最新一次 attempt；失败不影响已保存的行
    for (number, column, new_value) in &corrected {
        if let Err(e) = mt_db::llm_calls::mark_overridden(
            &st.pools.meta,
            run_id,
            *number as i64,
            column,
            new_value,
        )
        .await
        {
            tracing::warn!(
                run = %run_id,
                row = number,
                column = %column,
                error = %e,
                "LLM 调用记录纠正回写失败"
            );
        }
    }
    Ok(shown)
}

/// 核对页的一行能否重试：出问题的是模型分类操作，再调一次模型可能就有结果了。
/// 返回 (节点 key, 节点名, 从出问题那一步起重跑的操作)。
fn retry_target(
    auto: &Automation,
    issue: &mt_flow::data::RowIssue,
) -> Option<(String, String, Vec<ProcessingStep>)> {
    let node = auto.steps.iter().find(|s| s.key == issue.step)?;
    let StepConfig::ProcessData { operations, .. } = &node.config else {
        return None;
    };
    let start = operations
        .iter()
        .position(|p| p.operation.output() == issue.column)
        .filter(|&i| matches!(operations[i].operation, Operation::Llm { .. }))?;
    Some((
        node.key.clone(),
        node.name.clone().unwrap_or_else(|| node.key.clone()),
        operations[start..].to_vec(),
    ))
}

/// 重试时解析模板要用的运行时上下文：触发数据、变量、记录快照和各步骤涉及的表，与 worker 执行时一致。
struct FlowRunEnv {
    input: Value,
    vars: HashMap<String, String>,
    record: Option<mt_core::record::Record>,
    ctx_schema: Option<TableSchema>,
    schemas: HashMap<Uuid, TableSchema>,
    step_tables: HashMap<String, Uuid>,
}

impl FlowRunEnv {
    async fn load(
        st: &AppState,
        auto: &Automation,
        run: &Run,
        state: &Value,
    ) -> Result<Self, ApiError> {
        let input = state["triggerData"].clone();
        let mut vars: HashMap<String, String> = input
            .get("vars")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        // 可选变量留空就当空值，和执行时一样
        for v in auto.trigger.variables() {
            if !v.required {
                vars.entry(v.key.clone()).or_default();
            }
        }
        let record = match input.get("after") {
            Some(v) => serde_json::from_value(v.clone()).ok(),
            None => match run.trigger.record_id {
                // 重跑 / 重试的预览是一次请求：派生值按请求时区算，与用户随后在列表里看到的一致
                Some(rid) => match records::schema_of(&st.pools.meta, rid).await {
                    Ok(schema) => records::get_tz(&st.pools.data, &schema, rid, st.default_tz())
                        .await
                        .ok(),
                    Err(_) => None,
                },
                None => None,
            },
        };
        let ctx_schema = tables::load_schema(&st.pools.meta, auto.table_id)
            .await
            .ok();
        let mut schemas = HashMap::new();
        let mut step_tables = HashMap::new();
        for s in &auto.steps {
            if let Some(t) = s.table_id() {
                step_tables.insert(s.key.clone(), t);
                if let Entry::Vacant(e) = schemas.entry(t)
                    && let Ok(sc) = tables::load_schema(&st.pools.meta, t).await
                {
                    e.insert(sc);
                }
            }
        }
        if let Some(sc) = &ctx_schema {
            schemas.insert(auto.table_id, sc.clone());
        }
        Ok(Self {
            input,
            vars,
            record,
            ctx_schema,
            schemas,
            step_tables,
        })
    }

    fn ctx<'a>(&'a self, run: &Run, state: &'a Value) -> RunCtx<'a> {
        RunCtx {
            record: self.record.as_ref(),
            item: None,
            step_path: vec![],
            trigger: TriggerValues {
                field_id: run.trigger.field_id,
                time: run.trigger.time,
                date: run.trigger.date,
                view_id: run.trigger.view_id,
                data: self.input.clone(),
            },
            vars: &self.vars,
            outputs: serde_json::from_value(state["outputs"].clone()).unwrap_or_default(),
            ctx_schema: self.ctx_schema.as_ref(),
            schemas: &self.schemas,
            step_tables: &self.step_tables,
            link_labels: HashMap::new(),
        }
    }
}

/// 手动重试：模型那次没给出可用的分类，这里再调一次模型，并重跑该节点里后面的操作；
/// 其它节点不重跑。行数据更新后重新按导入方案预览，仍需人工决定（如匹配到已有记录）时保持待核对。
pub async fn retry_flow_row(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Id2(run_id): Id2,
    LastText(number): LastText,
) -> Result<Json<Value>, ApiError> {
    let number = number
        .parse::<usize>()
        .map_err(|_| ApiError(invalid("number", "行号无效")))?;
    if number == 0 || number > 20_000 {
        return Err(ApiError(invalid("number", "行号无效")));
    }
    let ReviewContext {
        run,
        auto,
        payload,
        state,
        step: index,
        ..
    } = review_context(&st, &ident, id, run_id).await?;
    let Some(step) = auto.steps.get(index) else {
        return Err(ApiError(invalid("runId", "导入节点已变化")));
    };
    let StepConfig::ImportRecords { plan, .. } = &step.config else {
        return Err(ApiError(invalid("runId", "导入节点已变化")));
    };
    let old: Vec<mt_flow::data::FlowRow> = serde_json::from_value(state["rows"].clone())
        .map_err(|_| ApiError(invalid("runId", "预览损坏")))?;
    let row = old
        .iter()
        .find(|r| r.number == number && r.status == "review")
        .ok_or_else(|| ApiError(invalid("number", "该行无法重试")))?;
    let issue = row
        .issue
        .as_ref()
        .filter(|i| !i.step.is_empty())
        .ok_or_else(|| ApiError(invalid("number", "该行没有可重试的模型步骤")))?;
    let (node_key, node_name, operations) = retry_target(&auto, issue).ok_or_else(|| {
        ApiError(invalid(
            "number",
            "该行出错的不是模型分类步骤，请手动编辑或跳过",
        ))
    })?;
    // 操作里的 {{vars.*}} 等模板按运行当时的值解析
    let env = FlowRunEnv::load(&st, &auto, &run, &state).await?;
    let mut ctx = env.ctx(&run, &state);
    let raw = serde_json::to_value(&operations)
        .map_err(|_| ApiError(invalid("number", "处理操作格式不正确")))?;
    let requests = ctx.link_requests(&raw);
    ctx.link_labels = mt_db::links::display_labels(&st.pools, &requests, st.default_tz()).await?;
    let operations: Vec<ProcessingStep> = ctx
        .resolve_typed(&operations, "处理操作")
        .map_err(|m| ApiError(invalid("number", m)))?;
    // 只带这一行重跑：行号要对上原行（row_offset + 1 = number），来路记成 automation_retry，attempt 自动 +1
    let call = mt_flow::models::CallContext {
        origin: Some(mt_db::llm_calls::Origin::AutomationRetry),
        run_id: Some(run_id),
        row_offset: number as i64 - 1,
        step_id: Some(node_key.clone()),
        step_name: Some(node_name.clone()),
        base_id: Some(auto.base_id),
        actor_id: Some(ident.user_id),
        ..Default::default()
    };
    let output = mt_flow::data::process_many(
        &st.pools,
        json!([row.cells]),
        None,
        &operations,
        &node_key,
        &node_name,
        &call,
        st.settings().model_policy(),
    )
    .await?;
    if let Some(err) = output["errors"].as_object().and_then(|m| m.values().next()) {
        let message = err["message"].as_str().unwrap_or("模型仍未给出结果");
        return Err(ApiError(invalid("number", message)));
    }
    let cells: mt_core::import_plan::Cells = serde_json::from_value(output["rows"][0].clone())
        .map_err(|_| ApiError(invalid("runId", "预览损坏")))?;
    let mut choice = plan.clone();
    if let Some(v) = payload
        .get("createLinkedRecords")
        .and_then(|v| v.get(&step.key))
        .and_then(Value::as_bool)
    {
        choice.create_linked_records = v;
    }
    let mut new_row = mt_flow::data::preview(&st.pools, json!([cells]), &choice, st.default_tz())
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| ApiError(invalid("cells", "行数据为空")))?;
    new_row.number = number;
    if mt_flow::data::conflicts(plan, &new_row, &old) {
        return Err(ApiError(invalid(
            "number",
            "重试后的数据与其他行匹配键重复，请手动编辑或跳过",
        )));
    }
    let value = json!(new_row);
    automations::replace_flow_row(&st.pools.meta, id, run_id, number, state, value.clone()).await?;
    let schema = tables::load_schema(&st.pools.meta, plan.table_id).await?;
    let labels = before_link_labels(&st, &schema, plan, &[&value]).await?;
    let source_labels = source_link_labels(&st, &auto, index, &[&value]).await?;
    Ok(Json(preview_row(
        &value,
        &schema,
        plan,
        &labels,
        &source_labels,
        row_retryable(&auto, &value),
    )))
}

pub async fn approve_flow(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Id2(run_id): Id2,
) -> Result<StatusCode, ApiError> {
    let ctx = review_context(&st, &ident, id, run_id).await?;
    let rows = ctx.state["rows"]
        .as_array()
        .ok_or_else(|| ApiError(invalid("runId", "预览不存在")))?;
    if rows.iter().any(|r| r["status"] == "review") {
        return Err(ApiError(invalid("runId", "请先处理待核对行")));
    }
    automations::approve_flow(&st.pools.meta, id, run_id).await?;
    Ok(StatusCode::ACCEPTED)
}

pub async fn skip_flow_row(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Id2(run_id): Id2,
    LastText(number): LastText,
) -> Result<StatusCode, ApiError> {
    review_context(&st, &ident, id, run_id).await?;
    let number = number
        .parse::<usize>()
        .map_err(|_| ApiError(invalid("number", "行号无效")))?;
    if number == 0 || number > 20_000 {
        return Err(ApiError(invalid("number", "行号无效")));
    }
    automations::skip_flow_row(&st.pools.meta, id, run_id, number).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// 核对页批量跳过（多选后一次跳过）。本来就是跳过状态的行不动，也不算错。
pub async fn skip_flow_rows_handler(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Id2(run_id): Id2,
    Body(input): Body<FlowSkipInput>,
) -> Result<StatusCode, ApiError> {
    if input.numbers.is_empty() || input.numbers.len() > 1000 {
        return Err(ApiError(invalid("numbers", "请选择要跳过的行")));
    }
    if input.numbers.iter().any(|n| *n == 0 || *n > 20_000) {
        return Err(ApiError(invalid("numbers", "行号无效")));
    }
    review_context(&st, &ident, id, run_id).await?;
    let mut numbers = input.numbers;
    numbers.sort_unstable();
    numbers.dedup();
    automations::skip_flow_rows(&st.pools.meta, id, run_id, &numbers).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// 撤销手动跳过：把跳之前的写入方式 / 状态放回去，返回这一行现在的样子。
pub async fn unskip_flow_row(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Id2(run_id): Id2,
    LastText(number): LastText,
) -> Result<Json<Value>, ApiError> {
    let number = number
        .parse::<usize>()
        .map_err(|_| ApiError(invalid("number", "行号无效")))?;
    flow_row_number(number)?;
    let ctx = review_context(&st, &ident, id, run_id).await?;
    if !automations::unskip_flow_row(&st.pools.meta, id, run_id, number).await? {
        return Err(ApiError(invalid("number", "这行不是手动跳过的，无法撤销")));
    }
    let (_, state) = automations::flow_input(&st.pools.meta, run_id).await?;
    let row = state
        .and_then(|s| {
            s["rows"]
                .as_array()
                .map(|r| r.iter().find(|r| r["number"] == number).cloned())
        })
        .flatten()
        .ok_or_else(|| ApiError(invalid("number", "行号无效")))?;
    let restored: mt_flow::data::FlowRow =
        serde_json::from_value(row.clone()).map_err(|_| ApiError(invalid("runId", "预览损坏")))?;
    let shown = ctx.shown(&st, &[restored]).await?;
    Ok(Json(shown.into_iter().next().unwrap_or(Value::Null)))
}

pub async fn runs(
    State(st): State<AppState>,
    Id(id): Id,
    Params(p): Params,
) -> Result<Json<RunPage>, ApiError> {
    reject_unknown(&p)?;
    let limit = parse_limit(
        p.get("limit").map(String::as_str),
        50,
        MAX_RUN_LIMIT,
        "limit",
    )? as i64;
    let cursor = cursor_of(&p)?;
    let status = match p
        .get("status")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
    {
        None => None,
        Some(raw) => Some(RunStatus::parse(raw).ok_or_else(|| {
            ApiError(invalid(
                "status",
                "必须是 queued、running、success 或 failed",
            ))
        })?),
    };
    let (items, next) = automations::list_runs(
        &st.pools.meta,
        id,
        &RunQuery {
            limit,
            cursor,
            status,
        },
    )
    .await?;
    Ok(Json(RunPage {
        runs: items,
        next_cursor: next,
    }))
}

pub async fn run_one(
    State(st): State<AppState>,
    Id(id): Id,
    Id2(run_id): Id2,
) -> Result<Json<Run>, ApiError> {
    Ok(Json(
        automations::get_run(&st.pools.meta, id, run_id).await?,
    ))
}

pub async fn run_deliveries(
    State(st): State<AppState>,
    Id(id): Id,
    Id2(run_id): Id2,
) -> Result<Json<Vec<mt_db::notification_deliveries::DeliveryStatus>>, ApiError> {
    automations::get_run(&st.pools.meta, id, run_id).await?;
    Ok(Json(
        mt_db::notification_deliveries::list_for_run(&st.pools.meta, run_id).await?,
    ))
}

pub async fn retry_delivery(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Id2(run_id): Id2,
    Id3(delivery_id): Id3,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let auto = mt_db::automations::get(&st.pools.meta, id).await?;
    mt_db::permissions::check_executor(&st.pools.meta, auto.base_id, ident.user_id).await?;
    automations::get_run(&st.pools.meta, id, run_id).await?;
    mt_db::notification_deliveries::retry_failed(&st.pools.meta, run_id, delivery_id).await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "deliveryId": delivery_id })),
    ))
}

pub async fn rerun(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Id2(run_id): Id2,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let run_id = automations::rerun(&st.pools.meta, id, run_id, ident.user_id).await?;
    Ok((StatusCode::ACCEPTED, Json(json!({ "runId": run_id }))))
}

pub async fn resume_run(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Id2(run_id): Id2,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let auto = mt_db::automations::get(&st.pools.meta, id).await?;
    mt_db::permissions::check_executor(&st.pools.meta, auto.base_id, ident.user_id).await?;
    mt_db::automations::resume(&st.pools.meta, id, run_id, ident.user_id).await?;
    Ok((StatusCode::ACCEPTED, Json(json!({ "runId": run_id }))))
}

/// 点按钮（合同 §5）：字段得是这条记录所在表的按钮字段；没绑定 / 没发布 / 停用 / 已删都是 409。
pub async fn click_button(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(record_id): Id,
    Id2(field_id): Id2,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let schema = records::schema_of(&st.pools.meta, record_id).await?;
    let sc = scope::for_record(&st, &ident, record_id).await?;
    records::get_in(&st.pools.data, &schema, record_id, &sc, st.default_tz()).await?;
    // 看不见的字段等同于不存在。
    let visible = sc.visible_schema(&schema);
    let Some(f) = visible.get(field_id) else {
        return Err(ApiError(AppError::new(
            ErrorCode::ResourceNotFound,
            "字段不存在，或者不属于这条记录所在的表",
        )));
    };
    let mt_core::field::FieldOptions::Button {
        automation_id: Some(auto_id),
        ..
    } = &f.options
    else {
        return Err(match f.ty {
            mt_core::field::FieldType::Button => ApiError(AppError::new(
                ErrorCode::ButtonUnbound,
                "这个按钮还没有绑定自动化",
            )),
            _ => ApiError(invalid("fieldId", "这个字段不是按钮字段")),
        });
    };
    let (run_id, merged) = match automations::enqueue_button(
        &st.pools.meta,
        *auto_id,
        record_id,
        field_id,
        ident.user_id,
    )
    .await
    {
        Ok(v) => v,
        // 自动化已被删：合同要 409，并且说清楚是哪一种
        Err(e) if e.code == ErrorCode::ResourceNotFound => {
            return Err(ApiError(AppError::new(
                ErrorCode::AutomationNotActive,
                "这个按钮绑定的自动化已被删除",
            )));
        }
        Err(e) => return Err(ApiError(e)),
    };
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "runId": run_id, "merged": merged })),
    ))
}

fn cursor_of(p: &HashMap<String, String>) -> Result<Option<Cursor>, ApiError> {
    match p
        .get("cursor")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
    {
        None => Ok(None),
        Some(raw) => match Cursor::decode(raw) {
            Ok(c) => Ok(Some(c)),
            Err(mut e) => {
                if let Some(Value::Object(d)) = &mut e.details {
                    d.insert("field".into(), json!("cursor"));
                }
                Err(ApiError(e))
            }
        },
    }
}

fn reject_unknown(p: &HashMap<String, String>) -> Result<(), ApiError> {
    match p
        .keys()
        .find(|k| !["limit", "cursor", "status"].contains(&k.as_str()))
    {
        Some(k) => Err(ApiError(invalid(k, "不认识的查询参数"))),
        None => Ok(()),
    }
}
