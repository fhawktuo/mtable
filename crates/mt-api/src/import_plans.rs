//! 手动上传的可复用处理方案。运行使用发布版本的快照，预览不写业务数据。
use std::collections::{BTreeMap, HashSet};

use axum::{Json, extract::State, http::StatusCode};
use mt_core::{
    AppError, ErrorCode, Role,
    import::{self, ConvertCtx},
    import_plan::{
        self, Cells, ExecutionMode, Mapping, MatchAction, MissingAction, Operation, PlanConfig,
    },
    record::{TableSchema, normalize_write},
    scope::Scope,
};
use mt_db::{
    capture::WriteCtx,
    import_plans as db,
    import_plans::{ExpectedMatch, Plan, Run},
    records, tables,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    error::ApiError,
    extract::{Body, Id},
    identity::{Ident, Identity},
    scope,
    state::AppState,
};

fn invalid(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ValidationFailed, message)
}
fn forbidden() -> AppError {
    AppError::new(ErrorCode::Forbidden, "没有访问此运行的权限")
}
fn config(value: &Value) -> Result<PlanConfig, AppError> {
    serde_json::from_value(value.clone()).map_err(|_| invalid("方案配置格式不正确"))
}
fn name(s: &str) -> Result<&str, AppError> {
    let s = s.trim();
    if s.is_empty() || s.chars().count() > 100 {
        return Err(invalid("方案名称须为 1 至 100 个字符"));
    }
    Ok(s)
}
async fn table_for(
    st: &AppState,
    ident: &Identity,
    base: Uuid,
    table: Uuid,
) -> Result<(TableSchema, Scope), AppError> {
    if tables::base_of(&st.pools.meta, table).await? != base {
        return Err(invalid("目标表不属于此数据空间"));
    }
    let schema = tables::load_schema(&st.pools.meta, table).await?;
    let sc = scope::for_table(st, ident, table).await.map_err(|e| e.0)?;
    sc.check_import()?;
    Ok((schema, sc))
}
async fn validate(
    st: &AppState,
    ident: &Identity,
    base: Uuid,
    cfg: &PlanConfig,
) -> Result<(), AppError> {
    cfg.validate().map_err(invalid)?;
    let (schema, sc) = table_for(st, ident, base, cfg.table_id).await?;
    let patch = Value::Object(
        cfg.mappings
            .iter()
            .map(|m| (m.field_id.to_string(), Value::Null))
            .collect(),
    );
    sc.check_write(&patch)?;
    for m in &cfg.mappings {
        let f = schema
            .get(m.field_id)
            .ok_or_else(|| invalid("映射字段已删除"))?;
        if !import::is_mappable(f.ty) || f.invalidated {
            return Err(invalid(format!("字段「{}」不能导入", f.name)));
        }
    }
    for id in cfg.match_groups.iter().flatten() {
        let f = schema.get(*id).ok_or_else(|| invalid("匹配字段已删除"))?;
        if f.ty.is_link() || f.ty.is_file() || f.ty == mt_core::field::FieldType::MultiSelect {
            return Err(invalid("匹配字段需为文本、数字、日期、单选或勾选字段"));
        }
    }
    let models = db::models(&st.pools.meta).await?;
    for step in &cfg.steps {
        if let Operation::Llm {
            connection_id,
            source,
            ..
        } = &step.operation
        {
            if !models.iter().any(|m| Some(m.id) == *connection_id) {
                return Err(invalid("模型连接不存在"));
            }
            if let Some(source) = source {
                crate::automations::check_category_access(st, ident, base, source).await?;
            }
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanInput {
    name: String,
    config: Value,
    revision: Option<i64>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Revision {
    revision: i64,
}

pub async fn list(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(base): Id,
) -> Result<Json<Value>, ApiError> {
    mt_db::bases::get(&st.pools.meta, base).await?;
    if !crate::scope::for_base(&st, &ident, base).await?.is_all() {
        return Ok(Json(json!({"items":[]})));
    }
    Ok(Json(
        json!({ "items": db::list(&st.pools.meta, base).await? }),
    ))
}
pub async fn get(State(st): State<AppState>, Id(id): Id) -> Result<Json<Plan>, ApiError> {
    Ok(Json(db::get(&st.pools.meta, id).await?))
}

/// 旧方案保留，转换结果作为自动化草稿由用户检查后发布。
pub async fn migrate_automation(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<Json<mt_core::automation::Automation>, ApiError> {
    let old = db::get(&st.pools.meta, id).await?;
    if let Some(existing) = old.migrated_automation_id
        && let Ok(a) = mt_db::automations::get(&st.pools.meta, existing).await
    {
        crate::automations::check_flow_access(
            &st,
            &ident,
            a.table_id,
            a.trigger.kind().needs_record(),
            &a.steps.iter().map(|s| s.to_value()).collect::<Vec<_>>(),
        )
        .await?;
        return Ok(Json(a));
    }
    let mut plan = config(&old.draft)?;
    validate(&st, &ident, old.base_id, &plan).await?;
    // 旧方案的处理步骤放进同一个处理节点，按原顺序执行
    let operations = std::mem::take(&mut plan.steps);
    let mut steps = Vec::new();
    let mut input = "{{trigger.rows}}".to_owned();
    if !operations.is_empty() {
        steps.push(json!({"key":"p1","type":"process_data","config":{"input":input,"operations":operations}}));
        input = "{{steps.p1.rows}}".to_owned();
    }
    steps.push(
        json!({"key":"import1","type":"import_records","config":{"input":input,"plan":plan}}),
    );
    crate::automations::check_flow_access(&st, &ident, plan.table_id, false, &steps).await?;
    let automation = mt_db::import_plans::migrate_automation(
        &st.pools.meta,
        id,
        ident.user_id,
        old.revision,
        mt_core::automation::AutomationInput {
            table_id: plan.table_id,
            name: old.name,
            description: None,
            trigger: json!({"type":"file_uploaded","config":{}}),
            steps,
            graph: None,
        },
        st.webhook_allow_private(),
    )
    .await?;
    crate::live::meta_changed(
        &st,
        &ident,
        mt_core::live::Entity::Automation,
        "create",
        automation.id,
    )
    .await;
    Ok(Json(automation))
}
pub async fn create(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(base): Id,
    Body(input): Body<PlanInput>,
) -> Result<(StatusCode, Json<Plan>), ApiError> {
    mt_db::bases::get(&st.pools.meta, base).await?;
    let cfg = config(&input.config)?;
    let table = cfg.table_id;
    table_for(&st, &ident, base, table).await?;
    let canonical = serde_json::to_value(cfg).map_err(|_| AppError::internal("方案序列化失败"))?;
    Ok((
        StatusCode::CREATED,
        Json(
            db::create(
                &st.pools.meta,
                base,
                ident.user_id,
                name(&input.name)?,
                canonical,
            )
            .await?,
        ),
    ))
}
pub async fn save(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(input): Body<PlanInput>,
) -> Result<Json<Plan>, ApiError> {
    let plan = db::get(&st.pools.meta, id).await?;
    let cfg = config(&input.config)?;
    let table = cfg.table_id;
    table_for(&st, &ident, plan.base_id, table).await?;
    let revision = input.revision.ok_or_else(|| invalid("缺少方案版本"))?;
    let canonical = serde_json::to_value(cfg).map_err(|_| AppError::internal("方案序列化失败"))?;
    Ok(Json(
        db::save(&st.pools.meta, id, revision, name(&input.name)?, canonical).await?,
    ))
}
pub async fn publish(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(input): Body<Revision>,
) -> Result<Json<Plan>, ApiError> {
    let plan = db::get(&st.pools.meta, id).await?;
    validate(&st, &ident, plan.base_id, &config(&plan.draft)?).await?;
    Ok(Json(db::publish(&st.pools.meta, id, input.revision).await?))
}
pub async fn remove(State(st): State<AppState>, Id(id): Id) -> Result<StatusCode, ApiError> {
    db::remove(&st.pools.meta, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartInput {
    import_id: Uuid,
    sheet: usize,
    mappings: Option<Vec<Mapping>>,
    bindings: Option<BTreeMap<String, String>>,
    create_linked_records: Option<bool>,
}
pub async fn start(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    Body(input): Body<StartInput>,
) -> Result<(StatusCode, Json<Run>), ApiError> {
    let plan = db::get(&st.pools.meta, id).await?;
    let published = plan
        .published
        .as_ref()
        .ok_or_else(|| invalid("请先发布方案"))?;
    let mut cfg = config(published)?;
    if let Some(mappings) = input.mappings {
        cfg.mappings = mappings;
    }
    if let Some(value) = input.create_linked_records {
        cfg.create_linked_records = value;
    }
    validate(&st, &ident, plan.base_id, &cfg).await?;
    let job = mt_db::jobs::get(&st.pools.meta, input.import_id).await?;
    if job.base_id != Some(plan.base_id)
        || job.requested_by != ident.user_id
        || job.kind != "import"
        || job.status != "analyzed"
        || mt_db::imports::source_expired(&job)
    {
        return Err(invalid("上传任务不可用").into());
    }
    let key = job
        .storage_key
        .as_ref()
        .ok_or_else(|| invalid("上传文件已过期"))?;
    let bytes = st
        .storage()
        .get(key)
        .await?
        .ok_or_else(|| invalid("上传文件已过期"))?;
    let opened = mt_db::imports::open_source(&job, bytes, st.import_limits().max_rows).await?;
    let sheet_name = opened
        .names()
        .into_iter()
        .find(|(i, _)| *i == input.sheet)
        .map(|(_, n)| n)
        .ok_or_else(|| invalid("工作表不存在"))?;
    let mut rows = opened.rows(input.sheet)?;
    let header = rows.next().ok_or_else(|| invalid("工作表为空"))??;
    let headers = import::clean_headers(&header.cells);
    if headers.iter().collect::<HashSet<_>>().len() != headers.len() {
        return Err(invalid("文件表头名称重复且无法区分，请先修改表头").into());
    }
    let mut bindings = BTreeMap::new();
    for source in cfg.source_fields() {
        let column = input
            .bindings
            .as_ref()
            .and_then(|b| b.get(&source))
            .cloned()
            .unwrap_or_else(|| source.clone());
        if !headers.contains(&column) {
            return Err(invalid(format!("找不到来源列「{source}」，请核对映射")).into());
        }
        bindings.insert(source, column);
    }
    let max_rows = (st.settings().models.plan_max_rows.max(1) as usize)
        .min(st.import_limits().max_rows.max(0) as usize);
    let mut source = Vec::new();
    for row in rows {
        let row = row?;
        if source.len() >= max_rows {
            return Err(invalid(format!("处理方案每次最多 {max_rows} 行")).into());
        }
        let mut cells: Cells = headers
            .iter()
            .enumerate()
            .map(|(i, h)| {
                (
                    h.clone(),
                    row.cells.get(i).and_then(|c| c.clone()).unwrap_or_default(),
                )
            })
            .collect();
        let original = cells.clone();
        for (source, column) in &bindings {
            cells.insert(
                source.clone(),
                original.get(column).cloned().unwrap_or_default(),
            );
        }
        source.push((row.line as i64, json!(cells)));
    }
    if source.is_empty() {
        return Err(invalid("工作表没有数据行").into());
    }
    let cfg_json = serde_json::to_value(&cfg).map_err(|_| AppError::internal("方案序列化失败"))?;
    let run = db::create_run(
        &st.pools.meta,
        &plan,
        ident.user_id,
        &job,
        &sheet_name,
        source,
        cfg_json,
    )
    .await?;
    if let Err(e) =
        mt_db::imports::cleanup_discarded(&st.pools, st.storage().as_ref(), input.import_id).await
    {
        tracing::warn!(error = %e, "处理方案的临时上传文件清理失败");
    }
    spawn(st, ident, run.id, "processing");
    Ok((StatusCode::ACCEPTED, Json(run)))
}

async fn own_run(st: &AppState, ident: &Identity, id: Uuid) -> Result<Run, AppError> {
    let run = db::run(&st.pools.meta, id).await?;
    if run.requested_by != ident.user_id {
        return Err(forbidden());
    }
    let cfg = config(&run.config)?;
    let (_, sc) = table_for(
        st,
        ident,
        db::get(&st.pools.meta, run.plan_id).await?.base_id,
        cfg.table_id,
    )
    .await?;
    for m in &cfg.mappings {
        if sc.hides(m.field_id) {
            return Err(forbidden());
        }
    }
    Ok(run)
}
pub async fn runs(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    db::get(&st.pools.meta, id).await?;
    Ok(Json(
        json!({ "items": db::runs(&st.pools.meta, id, ident.user_id).await? }),
    ))
}
pub async fn status(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let run = own_run(&st, &ident, id).await?;
    Ok(Json(
        json!({ "run": run, "counts": db::counts(&st.pools.meta, id).await? }),
    ))
}
#[derive(Deserialize)]
pub struct RowQuery {
    after: Option<i64>,
    limit: Option<i64>,
    status: Option<String>,
}
pub async fn rows(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
    axum::extract::Query(q): axum::extract::Query<RowQuery>,
) -> Result<Json<Value>, ApiError> {
    let run = own_run(&st, &ident, id).await?;
    let cfg = config(&run.config)?;
    let sc = scope::for_table(&st, &ident, cfg.table_id).await?;
    if q.status.as_deref().is_some_and(|s| {
        !matches!(
            s,
            "pending" | "ready" | "skip" | "review" | "created" | "updated"
        )
    }) {
        return Err(invalid("行状态不合法").into());
    }
    let mut rows = db::rows_filtered(
        &st.pools.meta,
        id,
        q.after.unwrap_or(0).max(0),
        q.limit.unwrap_or(100).clamp(1, 200),
        q.status.as_deref(),
    )
    .await?;
    if !sc.is_all() {
        for row in &mut rows {
            if let Some(result) = row.result.as_mut()
                && let Some(expected) = result
                    .get("expected")
                    .and_then(|v| serde_json::from_value::<ExpectedMatch>(v.clone()).ok())
                && records::get_in(
                    &st.pools.data,
                    &tables::load_schema(&st.pools.meta, cfg.table_id).await?,
                    expected.id,
                    &sc,
                    st.default_tz(),
                )
                .await
                .is_err()
            {
                *result =
                    json!({"status":"review","action":"review","reason":"匹配记录的权限已变化"});
            }
        }
    }
    Ok(Json(
        json!({ "items": rows, "next": rows.last().map(|r| r.row_number) }),
    ))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StepTrace {
    step_id: String,
    output: String,
    kind: String,
    state: String,
    rule: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RowResult {
    status: String,
    action: String,
    reason: Option<String>,
    cells: Cells,
    data: Value,
    match_data: Value,
    expected: Option<ExpectedMatch>,
    before: Option<Value>,
    llm_calls: usize,
    match_count: usize,
    #[serde(default)]
    planned_links: Vec<mt_db::imports::PlannedLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    link_signature: Option<String>,
    #[serde(default)]
    trace: Vec<StepTrace>,
}
impl RowResult {
    fn review(cells: Cells, reason: impl Into<String>, calls: usize) -> Self {
        Self {
            status: "review".into(),
            action: "review".into(),
            reason: Some(reason.into()),
            cells,
            data: json!({}),
            match_data: json!({}),
            expected: None,
            before: None,
            llm_calls: calls,
            match_count: 0,
            planned_links: Vec::new(),
            link_signature: None,
            trace: Vec::new(),
        }
    }
}

async fn related_scopes(
    st: &AppState,
    ident: &Identity,
    schema: &TableSchema,
) -> Result<BTreeMap<Uuid, Scope>, AppError> {
    let mut scopes = BTreeMap::new();
    for field in &schema.fields {
        if let Some((id, _, _)) = field.link_options() {
            let linked = scope::for_table(st, ident, id).await.map_err(|e| e.0)?;
            linked.check_import()?;
            scopes.insert(id, linked);
        }
    }
    Ok(scopes)
}

async fn prepare_result(
    st: &AppState,
    cfg: &PlanConfig,
    schema: &TableSchema,
    sc: &Scope,
    links: &BTreeMap<Uuid, Scope>,
    cells: Cells,
    calls: usize,
) -> Result<RowResult, AppError> {
    let convert_ctx = ConvertCtx {
        time_zone: st.default_tz(),
        excel_dates: true,
        new_choices: false,
    };
    let mut data = serde_json::Map::new();
    for m in &cfg.mappings {
        let f = schema
            .get(m.field_id)
            .ok_or_else(|| invalid("映射字段已删除"))?;
        let raw = cells.get(&m.source).map(String::as_str);
        if f.ty.is_link() {
            if let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) {
                data.insert(m.field_id.to_string(), json!(s));
            }
        } else {
            let c = import::convert(f, raw, &convert_ctx)
                .map_err(|e| invalid(format!("{}：{e}", f.name)))?;
            if let Some(v) = c.value {
                data.insert(m.field_id.to_string(), v);
            }
        }
    }
    let mut data = Value::Object(data);
    sc.check_write(&data)?;
    let matches = db::matches(
        &st.pools,
        schema,
        &cfg.match_groups,
        &data,
        sc,
        st.default_tz(),
    )
    .await?;
    let (status, action, reason, expected, before) = match matches.as_slice() {
        [] => match cfg.on_missing {
            MissingAction::Create => ("ready", "create", None, None, None),
            MissingAction::Skip => (
                "skip",
                "skip",
                Some("未匹配，按策略跳过".into()),
                None,
                None,
            ),
            MissingAction::Review => (
                "review",
                "review",
                Some("未匹配，请核对".into()),
                None,
                None,
            ),
        },
        [r] => {
            let expected = Some(ExpectedMatch {
                id: r.id,
                version: r.version,
            });
            match cfg.on_match {
                MatchAction::Update => ("ready", "update", None, expected, Some(r.data.clone())),
                MatchAction::Skip => (
                    "skip",
                    "skip",
                    Some("已匹配，按策略跳过".into()),
                    expected,
                    Some(r.data.clone()),
                ),
                MatchAction::Review => (
                    "review",
                    "review",
                    Some("已匹配，请选择操作".into()),
                    expected,
                    Some(r.data.clone()),
                ),
            }
        }
        _ => (
            "review",
            "review",
            Some("匹配到多条记录，请核对匹配字段".into()),
            None,
            None,
        ),
    };
    let (planned_links, link_signature) = mt_db::imports::preview_plan_links(
        &st.pools,
        schema,
        cfg,
        &mut data,
        if action == "update" {
            before.as_ref()
        } else {
            None
        },
        links,
        st.default_tz(),
    )
    .await?;
    let match_data = data.clone();
    if action == "create" {
        normalize_write(schema, &data, None)?;
    }
    if action == "update" {
        retain_update_fields(&mut data, &cfg.update_fields);
    }
    Ok(RowResult {
        status: status.into(),
        action: action.into(),
        reason,
        cells,
        data,
        match_data,
        expected,
        before,
        llm_calls: calls,
        match_count: matches.len(),
        planned_links,
        link_signature,
        trace: Vec::new(),
    })
}
fn retain_update_fields(data: &mut Value, fields: &[Uuid]) {
    if let Some(obj) = data.as_object_mut() {
        obj.retain(|key, _| Uuid::parse_str(key).is_ok_and(|id| fields.contains(&id)));
    }
}

fn signatures(cfg: &PlanConfig, data: &Value) -> Vec<String> {
    cfg.match_groups
        .iter()
        .enumerate()
        .filter_map(|(i, group)| {
            let values: Option<Vec<Value>> = group
                .iter()
                .map(|id| {
                    let v = data.get(id.to_string())?;
                    if v.is_null() {
                        return None;
                    }
                    if let Some(s) = v.as_str() {
                        if s.trim().is_empty() {
                            return None;
                        }
                        Some(json!(s.trim().to_lowercase()))
                    } else {
                        Some(v.clone())
                    }
                })
                .collect();
            values.map(|v| format!("{i}:{}", json!(v)))
        })
        .collect()
}

fn spawn(st: AppState, ident: Identity, id: Uuid, phase: &'static str) {
    tokio::spawn(async move {
        let token = mt_core::new_id();
        match db::claim(&st.pools.meta, id, phase, token).await {
            Ok(true) => {}
            Ok(false) => return,
            Err(e) => {
                tracing::warn!(error=%e, "领取导入方案任务失败");
                return;
            }
        }
        let started = std::time::Instant::now();
        match work(&st, &ident, id, phase, token).await {
            Ok(()) => tracing::info!(
                run = %id,
                phase,
                ms = started.elapsed().as_millis() as u64,
                "import plan job finished"
            ),
            Err(e) => {
                tracing::warn!(run=%id, code=e.code.code(), "导入方案任务暂停");
                let _ = db::release(&st.pools.meta, id, token, &e.message).await;
            }
        }
    });
}

async fn current_identity(st: &AppState, ident: &Identity) -> Result<Identity, AppError> {
    if st.fixed_identity.is_some() {
        return Ok(ident.clone());
    }
    let role = mt_db::auth::member_role(&st.pools.meta, mt_db::DEFAULT_WORKSPACE_ID, ident.user_id)
        .await?;
    let effective = ident.effective_role().zip(role).map(|(a, b)| a.min(b));
    if effective.is_none_or(|r| r < Role::Editor) {
        return Err(forbidden());
    }
    let mut refreshed = ident.clone();
    refreshed.role = effective;
    Ok(refreshed)
}

async fn work(
    st: &AppState,
    ident: &Identity,
    id: Uuid,
    phase: &str,
    token: Uuid,
) -> Result<(), AppError> {
    let ident = current_identity(st, ident).await?;
    let run = db::run(&st.pools.meta, id).await?;
    let plan = db::get(&st.pools.meta, run.plan_id).await?;
    let cfg = config(&run.config)?;
    let schema = tables::load_schema(&st.pools.meta, cfg.table_id).await?;
    let sc = scope::for_table(st, &ident, cfg.table_id)
        .await
        .map_err(|e| e.0)?;
    sc.check_import()?;
    let links = related_scopes(st, &ident, &schema).await?;
    let mut seen = HashSet::new();
    let mut calls = 0usize;
    let mut candidates = BTreeMap::new();
    if phase == "processing" {
        for step in &cfg.steps {
            if let Operation::Llm {
                source: Some(source),
                ..
            } = &step.operation
            {
                candidates.insert(
                    step.id.clone(),
                    mt_flow::categories::prepare(&st.pools, source).await?,
                );
            }
        }
        let mut after = 0;
        loop {
            let page = db::rows(&st.pools.meta, id, after, 200).await?;
            if page.is_empty() {
                break;
            }
            for row in &page {
                after = row.row_number;
                if let Some(result) = &row.result
                    && let Ok(r) = serde_json::from_value::<RowResult>(result.clone())
                {
                    calls += r.llm_calls;
                    seen.extend(signatures(&cfg, &r.match_data));
                }
            }
        }
    }
    let mut after = 0;
    while let Some(row) = db::next_row(&st.pools.meta, id, phase == "writing", after).await? {
        if !db::renew(&st.pools.meta, id, token).await? {
            return Ok(());
        }
        after = row.row_number;
        if phase == "processing" {
            let mut cells: Cells = serde_json::from_value(row.source)
                .map_err(|_| AppError::internal("来源行格式错误"))?;
            let mut row_calls = 0;
            let mut failure = None;
            let mut trace = Vec::new();
            for step in &cfg.steps {
                let (kind, rule, state) = match &step.operation {
                    Operation::Rules {
                        rules, fallback, ..
                    } => {
                        let rule = rules.iter().position(|r| r.conditions.matches(&cells));
                        let state = if rule.is_some() {
                            "matched"
                        } else if fallback.is_some() {
                            "fallback"
                        } else {
                            "no_match"
                        };
                        ("rules", rule.map(|n| n + 1), state)
                    }
                    Operation::Llm { .. } => ("llm", None, "success"),
                    Operation::Transform { .. } => ("transform", None, "success"),
                };
                let mut entry = StepTrace {
                    step_id: step.id.clone(),
                    output: step.operation.output().into(),
                    kind: kind.into(),
                    state: state.into(),
                    rule,
                };
                if step.when.as_ref().is_some_and(|c| !c.matches(&cells)) {
                    entry.state = "skipped".into();
                    entry.rule = None;
                    trace.push(entry);
                    continue;
                }
                let result = match &step.operation {
                    Operation::Llm { .. } => {
                        if calls >= st.settings().models.plan_max_llm_calls.max(1) as usize {
                            Err(invalid("已达到本次模型调用上限"))
                        } else {
                            calls += 1;
                            row_calls += 1;
                            mt_flow::categories::classify(
                                &st.pools,
                                &step.operation,
                                &mut cells,
                                candidates.get(&step.id),
                                &mt_flow::models::CallContext {
                                    origin: Some(mt_db::llm_calls::Origin::ImportPlan),
                                    run_id: Some(id),
                                    row_number: Some(row.row_number),
                                    step_id: Some(step.id.clone()),
                                    base_id: Some(plan.base_id),
                                    actor_id: Some(ident.user_id),
                                    ..Default::default()
                                },
                                st.settings().model_policy(),
                            )
                            .await
                        }
                    }
                    op => import_plan::apply_local(op, &mut cells).map_err(invalid),
                };
                if let Err(e) = result {
                    entry.state = "failed".into();
                    trace.push(entry);
                    failure = Some(e.message);
                    break;
                }
                trace.push(entry);
            }
            if failure.is_none() {
                for step in &cfg.steps {
                    if let Operation::Rules { output, .. } = &step.operation
                        && cfg.mappings.iter().any(|m| m.source == *output)
                        && cells.get(output).is_none_or(|v| v.trim().is_empty())
                    {
                        failure = Some(format!("分类「{output}」没有命中，请核对"));
                        break;
                    }
                }
            }
            let mut result = if let Some(reason) = failure {
                RowResult::review(cells, reason, row_calls)
            } else {
                match prepare_result(st, &cfg, &schema, &sc, &links, cells.clone(), row_calls).await
                {
                    Ok(mut r) => {
                        let keys = signatures(&cfg, &r.match_data);
                        if keys.iter().any(|k| seen.contains(k)) {
                            r.status = "review".into();
                            r.action = "review".into();
                            r.reason = Some("文件中存在重复匹配键，请核对".into());
                        }
                        seen.extend(keys);
                        r
                    }
                    Err(e) => RowResult::review(cells, e.message, row_calls),
                }
            };
            result.trace = trace;
            if !db::renew(&st.pools.meta, id, token).await? {
                return Ok(());
            }
            db::set_row(&st.pools.meta, id, row.row_number, json!(result)).await?;
        } else {
            let mut r: RowResult = serde_json::from_value(row.result.unwrap_or(Value::Null))
                .map_err(|_| AppError::internal("预览行格式错误"))?;
            let latest = current_identity(st, &ident).await?;
            let current_scope = scope::for_table(st, &latest, cfg.table_id)
                .await
                .map_err(|e| e.0)?;
            current_scope.check_import()?;
            let expected = if r.action == "update" {
                r.expected.as_ref()
            } else {
                None
            };
            let ctx = WriteCtx::from(latest.actor())
                .with_bulk_id(id)
                .with_source(json!({"importPlanRunId": id}));
            let link_apply = Some(mt_db::imports::PlanLinkApply {
                plan: &cfg,
                cells: &r.cells,
                planned: &r.planned_links,
                scopes: &links,
                signature: r.link_signature.as_deref(),
            });
            let applied = db::apply(
                &st.pools,
                db::Apply {
                    run_id: id,
                    line: row.row_number,
                    schema: &schema,
                    groups: &cfg.match_groups,
                    data: &r.data,
                    match_data: &r.match_data,
                    expected,
                    scope: &current_scope,
                    ctx,
                    link_apply,
                },
                st.default_tz(),
            )
            .await;
            match applied {
                Ok(record_id) => {
                    r.status = if r.action == "update" {
                        "updated"
                    } else {
                        "created"
                    }
                    .into();
                    r.reason = Some(format!("记录 {record_id}"));
                }
                Err(e) => {
                    r.status = "review".into();
                    r.action = "review".into();
                    r.reason = Some(e.message);
                }
            }
            db::set_row(&st.pools.meta, id, row.row_number, json!(r)).await?;
        }
    }
    if !db::renew(&st.pools.meta, id, token).await? {
        return Ok(());
    }
    let counts = db::counts(&st.pools.meta, id).await?;
    // 处理阶段结束：行数、模型调用数、各状态分布一行 info（方案 §4.2 e）
    if phase == "processing" {
        tracing::info!(
            run = %id,
            rows = after,
            llm_calls = calls,
            counts = %counts,
            "import plan processed"
        );
    }
    let review = counts.get("review").and_then(Value::as_i64).unwrap_or(0) > 0;
    let next = if phase == "processing" {
        if cfg.execution_mode == ExecutionMode::Automatic && !review {
            "writing"
        } else {
            "review"
        }
    } else if review {
        "partial"
    } else {
        "done"
    };
    db::transition(&st.pools.meta, id, phase, next, None).await?;
    if next == "writing" {
        spawn(st.clone(), ident.clone(), id, "writing");
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditRow {
    cells: Cells,
    action: Option<String>,
}
pub async fn edit_row(
    State(st): State<AppState>,
    Ident(ident): Ident,
    axum::extract::Path((id, line)): axum::extract::Path<(Uuid, i64)>,
    Body(input): Body<EditRow>,
) -> Result<Json<Value>, ApiError> {
    let run = own_run(&st, &ident, id).await?;
    if run.status != "review" {
        return Err(invalid("只有待确认的运行可以编辑").into());
    }
    let mut cfg = config(&run.config)?;
    if input.action.as_deref() == Some("update") {
        cfg.on_match = MatchAction::Update;
    }
    let existing = db::rows(&st.pools.meta, id, line - 1, 1)
        .await?
        .into_iter()
        .next()
        .filter(|r| r.row_number == line)
        .ok_or_else(|| invalid("行不存在"))?;
    let old: RowResult = serde_json::from_value(existing.result.unwrap_or(Value::Null))
        .map_err(|_| invalid("预览行不可编辑"))?;
    if !matches!(old.status.as_str(), "ready" | "review" | "skip") {
        return Err(invalid("已写入的行不能再次核对").into());
    }
    if input.cells.len() > 500 || input.cells.values().any(|v| v.len() > 32768) {
        return Err(invalid("行数据过大").into());
    }
    let (schema, sc) = table_for(
        &st,
        &ident,
        db::get(&st.pools.meta, run.plan_id).await?.base_id,
        cfg.table_id,
    )
    .await?;
    let links = related_scopes(&st, &ident, &schema).await?;
    // 用户改了哪些格子：模型给的类别被改 = 一条纠正标签，保存后回写 llm_call（方案 §3.5）
    let mut corrected: Vec<(String, String)> = Vec::new();
    let result = if input.action.as_deref() == Some("skip") {
        let mut r = old;
        r.cells = input.cells;
        r.status = "skip".into();
        r.action = "skip".into();
        r.reason = Some("手动跳过".into());
        r
    } else {
        corrected = input
            .cells
            .iter()
            .filter(|(k, v)| old.cells.get(*k) != Some(*v))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let changed: HashSet<_> = corrected.iter().map(|(k, _)| k.clone()).collect();
        let mut r =
            prepare_result(&st, &cfg, &schema, &sc, &links, input.cells, old.llm_calls).await?;
        r.trace = old.trace;
        for entry in &mut r.trace {
            if changed.contains(&entry.output) {
                entry.state = "manual".into();
                entry.rule = None;
            }
        }
        if let Some(action) = input.action.as_deref() {
            match action {
                "create" if r.match_count == 0 => {
                    normalize_write(&schema, &r.match_data, None)?;
                    r.status = "ready".into();
                    r.action = "create".into();
                    r.reason = None;
                }
                "update" if r.expected.is_some() => {
                    if cfg.update_fields.is_empty() {
                        return Err(invalid("请在方案中配置允许更新的字段").into());
                    }
                    r.status = "ready".into();
                    r.action = "update".into();
                    r.reason = None;
                    r.data = r.match_data.clone();
                    retain_update_fields(&mut r.data, &cfg.update_fields);
                }
                _ => return Err(invalid("此行不允许该操作").into()),
            }
        }
        r
    };
    db::edit_review(&st.pools.meta, id, line, json!(result)).await?;
    // 回写只针对这一 run / 行 / 列的最新一次 attempt；没有模型调用的列改 0 行。失败不影响已保存的行
    for (column, value) in &corrected {
        if let Err(e) =
            mt_db::llm_calls::mark_overridden(&st.pools.meta, id, line, column, value).await
        {
            tracing::warn!(
                run = %id,
                row = line,
                column = %column,
                error = %e,
                "LLM 调用记录纠正回写失败"
            );
        }
    }
    Ok(Json(json!(result)))
}

pub async fn confirm(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<(StatusCode, Json<Run>), ApiError> {
    let run = own_run(&st, &ident, id).await?;
    if run.status != "review" {
        return Err(invalid("运行不在待确认状态").into());
    }
    let counts = db::counts(&st.pools.meta, id).await?;
    if counts.get("review").and_then(Value::as_i64).unwrap_or(0) > 0 {
        return Err(invalid("请先处理所有待核对行，或将其跳过").into());
    }
    db::transition(&st.pools.meta, id, "review", "writing", None).await?;
    spawn(st.clone(), ident, id, "writing");
    Ok((
        StatusCode::ACCEPTED,
        Json(db::run(&st.pools.meta, id).await?),
    ))
}
pub async fn resume(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<(StatusCode, Json<Run>), ApiError> {
    let run = own_run(&st, &ident, id).await?;
    if !matches!(run.status.as_str(), "processing" | "writing") {
        return Err(invalid("运行无法继续").into());
    }
    let phase = if run.status == "processing" {
        "processing"
    } else {
        "writing"
    };
    spawn(st, ident, id, phase);
    Ok((StatusCode::ACCEPTED, Json(run)))
}
pub async fn reopen(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<Json<Run>, ApiError> {
    let run = own_run(&st, &ident, id).await?;
    if run.status != "partial" {
        return Err(invalid("只有部分完成的运行可以重新核对").into());
    }
    db::transition(&st.pools.meta, id, "partial", "review", None).await?;
    Ok(Json(db::run(&st.pools.meta, id).await?))
}
pub async fn cancel(
    State(st): State<AppState>,
    Ident(ident): Ident,
    Id(id): Id,
) -> Result<Json<Run>, ApiError> {
    let run = own_run(&st, &ident, id).await?;
    if !matches!(run.status.as_str(), "processing" | "writing" | "review") {
        return Err(invalid("运行已结束").into());
    }
    db::transition(&st.pools.meta, id, &run.status, "cancelled", None).await?;
    Ok(Json(db::run(&st.pools.meta, id).await?))
}
