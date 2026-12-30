//! 仪表盘筛选配置与每个组件的有效筛选。
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use mt_core::dashboard_filter::{
    Anchor, AppliesTo, DashboardFilter, DateValue, FilterInput, FilterKind, FilterPatch,
    GrainValue, SelectValue, binding_error, date_range, parent_error, validate_options,
    validate_value, value_allowed,
};
use mt_core::error::AppError;
use mt_core::field::{FieldDef, FieldType, invalid};
use mt_core::query::{Conj, FilterGroup, FilterNode, FilterOp, FilterRule, Maybe};
use mt_core::scope::Scope;
use mt_core::stats::date_range_filter;
use mt_core::time;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{db_error, not_found};

const COLS: &str = "id, dashboard_id, label, kind, bindings, value, options, applies_to, parent_id, required, position, created_at, updated_at";

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    dashboard_id: Uuid,
    label: String,
    kind: String,
    bindings: Value,
    value: Option<Value>,
    options: Option<Value>,
    applies_to: Value,
    parent_id: Option<Uuid>,
    required: bool,
    position: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl Row {
    fn into_filter(self) -> Result<DashboardFilter, AppError> {
        let corrupt = |_: serde_json::Error| AppError::internal("仪表盘筛选配置损坏");
        Ok(DashboardFilter {
            id: self.id,
            dashboard_id: self.dashboard_id,
            label: self.label,
            kind: serde_json::from_value(json!(self.kind)).map_err(corrupt)?,
            bindings: serde_json::from_value(self.bindings).map_err(corrupt)?,
            value: self.value.filter(|v| !v.is_null()),
            options: self
                .options
                .filter(|v| !v.is_null())
                .map(serde_json::from_value)
                .transpose()
                .map_err(corrupt)?,
            applies_to: serde_json::from_value(self.applies_to).map_err(corrupt)?,
            parent_id: self.parent_id,
            required: self.required,
            position: self.position,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

pub async fn list(meta: &PgPool, dashboard_id: Uuid) -> Result<Vec<DashboardFilter>, AppError> {
    let sql = format!(
        "SELECT {COLS} FROM mt_meta.dashboard_filter WHERE dashboard_id = $1 AND deleted_at IS NULL ORDER BY position, id"
    );
    sqlx::query_as::<_, Row>(&sql)
        .bind(dashboard_id)
        .fetch_all(meta)
        .await
        .map_err(db_error)?
        .into_iter()
        .map(Row::into_filter)
        .collect()
}

pub async fn get(meta: &PgPool, id: Uuid) -> Result<DashboardFilter, AppError> {
    let sql =
        format!("SELECT {COLS} FROM mt_meta.dashboard_filter WHERE id = $1 AND deleted_at IS NULL");
    sqlx::query_as::<_, Row>(&sql)
        .bind(id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("仪表盘筛选"))?
        .into_filter()
}

async fn validate(meta: &PgPool, base_id: Uuid, input: &FilterInput) -> Result<(), AppError> {
    if input.parent_id.is_some() && input.kind != FilterKind::Select {
        return Err(parent_error());
    }
    if input.label.trim().is_empty() || input.label.trim().chars().count() > 100 {
        return Err(invalid("label", "名称长度须为 1–100 字"));
    }
    if input.bindings.len() > 100
        || (input.kind != FilterKind::TimeGrain && input.bindings.is_empty())
    {
        return Err(binding_error("请选择要绑定的表和字段"));
    }
    let mut choices = Vec::new();
    for (&table_id, &field_id) in &input.bindings {
        let table = crate::tables::get(meta, table_id)
            .await
            .map_err(|_| binding_error("绑定的表不存在"))?;
        if table.base_id != base_id {
            return Err(binding_error("绑定的表须属于当前数据空间"));
        }
        let field = table
            .fields
            .iter()
            .find(|f| f.id == field_id)
            .ok_or_else(|| binding_error("绑定的字段不属于该表"))?;
        let valid = match input.kind {
            FilterKind::Date => field.value_type().is_date(),
            FilterKind::Select => {
                matches!(field.ty, FieldType::SingleSelect | FieldType::MultiSelect)
            }
            FilterKind::TimeGrain => field.value_type().is_date(),
        };
        if !valid {
            return Err(binding_error("字段类型与筛选类型不匹配"));
        }
        choices.extend(field.choices().iter().map(|c| c.id.clone()));
    }
    validate_value(input.kind, input.value.as_ref())?;
    validate_options(input.kind, input.options.as_deref(), input.value.as_ref())?;
    if input.kind == FilterKind::Select
        && let Some(v) = input.value.as_ref().filter(|v| !v.is_null())
    {
        let selected: SelectValue =
            serde_json::from_value(v.clone()).map_err(|_| invalid("value", "选项格式不正确"))?;
        if selected.values.iter().any(|v| !choices.contains(v)) {
            return Err(invalid("value", "选项不属于绑定字段"));
        }
    }
    if input.kind == FilterKind::Select
        && let Some(options) = &input.options
        && options.iter().any(|option| {
            option["values"].as_array().is_none_or(|ids| {
                ids.iter().any(|id| {
                    id.as_str()
                        .is_none_or(|id| !choices.iter().any(|choice| choice == id))
                })
            })
        })
    {
        return Err(invalid("options", "选项不属于绑定字段"));
    }
    Ok(())
}

async fn validate_scope(
    meta: &PgPool,
    dashboard_id: Uuid,
    scope: &AppliesTo,
) -> Result<(), AppError> {
    if let AppliesTo::Some { widget_ids } = scope {
        let widgets = crate::dashboards::list_widgets(meta, dashboard_id).await?;
        if widget_ids
            .iter()
            .any(|id| !widgets.iter().any(|w| w.id == *id))
        {
            return Err(invalid("appliesTo", "组件不属于当前仪表盘"));
        }
    }
    Ok(())
}

async fn lock_dashboard(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    dash: Uuid,
) -> Result<(), AppError> {
    sqlx::query("SELECT id FROM mt_meta.dashboard WHERE id=$1 AND deleted_at IS NULL FOR UPDATE")
        .bind(dash)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("仪表盘"))?;
    Ok(())
}

// 所有结构变更在同一仪表盘锁内校验最终的父链，包括受父项修改影响的后代。
async fn validate_tree(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    dash: Uuid,
) -> Result<(), AppError> {
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "SELECT {COLS} FROM mt_meta.dashboard_filter WHERE dashboard_id=$1 AND deleted_at IS NULL"
    ))
    .bind(dash)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    let all = rows
        .into_iter()
        .map(Row::into_filter)
        .collect::<Result<Vec<_>, _>>()?;
    for f in &all {
        ancestors(&all, f)?;
    }
    Ok(())
}

fn ancestors(
    all: &[DashboardFilter],
    f: &DashboardFilter,
) -> Result<Vec<DashboardFilter>, AppError> {
    let mut chain = Vec::new();
    let mut next = f.parent_id;
    let mut common = f.bindings.keys().collect::<Vec<_>>();
    while let Some(id) = next {
        let mut parent = all
            .iter()
            .find(|x| x.id == id)
            .cloned()
            .ok_or_else(parent_error)?;
        common.retain(|id| parent.bindings.contains_key(id));
        if chain.len() >= 2
            || common.is_empty()
            || f.kind != FilterKind::Select
            || parent.kind != FilterKind::Select
        {
            return Err(parent_error());
        }
        parent.applies_to = AppliesTo::All;
        next = parent.parent_id;
        chain.push(parent);
    }
    Ok(chain)
}

pub async fn cascade_options(
    meta: &PgPool,
    ctx: &FilterContext<'_>,
    f: &DashboardFilter,
) -> Result<Vec<String>, AppError> {
    let parents = ancestors(ctx.filters, f)?;
    let parent_ctx = FilterContext {
        filters: &parents,
        ..*ctx
    };
    let mut seen = std::collections::HashSet::new();
    for (&table, &field) in &f.bindings {
        if parents.iter().any(|p| !p.bindings.contains_key(&table)) {
            continue;
        }
        let scope = ctx.scope.table(table);
        if scope.hides(field) || parents.iter().any(|p| scope.hides(p.bindings[&table])) {
            continue;
        }
        let schema = crate::tables::load_schema(meta, table).await?;
        let filter = effective(&parent_ctx, Uuid::nil(), table, &schema.fields, false).await?;
        if filter.needs_value.is_some() {
            continue;
        }
        let query = crate::dashboards::stats_query(
            filter.filter,
            vec![mt_core::stats::GroupBy {
                order: None,
                field_id: field,
                granularity: None,
            }],
            vec![],
        );
        let groups = crate::stats::stats_in(ctx.data, &schema, &query, None, ctx.tz, scope).await?;
        if let Some(choices) = schema.get(field) {
            for group in groups.into_iter().filter(|g| g.count > 0) {
                if let Some(choice) = choices
                    .choices()
                    .iter()
                    .find(|c| Some(&c.id) == group.key.as_ref())
                {
                    seen.insert(choice.name.clone());
                }
            }
        }
    }
    let mut ids = ctx
        .names
        .get(&f.id)
        .into_iter()
        .flatten()
        .filter(|(id, name)| {
            seen.contains(*name)
                && value_allowed(f.kind, f.options.as_deref(), &json!({"values":[id]}))
        })
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    ids.sort();
    Ok(ids)
}

pub async fn create(
    meta: &PgPool,
    dashboard_id: Uuid,
    input: FilterInput,
) -> Result<DashboardFilter, AppError> {
    let dash = crate::dashboards::get(meta, dashboard_id).await?;
    validate(meta, dash.base_id, &input).await?;
    validate_scope(meta, dashboard_id, &input.applies_to).await?;
    let mut tx = meta.begin().await.map_err(db_error)?;
    sqlx::query("SELECT id FROM mt_meta.dashboard WHERE id = $1 AND deleted_at IS NULL FOR UPDATE")
        .bind(dashboard_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("仪表盘"))?;
    let position: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(position), 0) + 1024 FROM mt_meta.dashboard_filter WHERE dashboard_id = $1 AND deleted_at IS NULL")
        .bind(dashboard_id).fetch_one(&mut *tx).await.map_err(db_error)?;
    let id = mt_core::new_id();
    sqlx::query("INSERT INTO mt_meta.dashboard_filter (id, dashboard_id, label, kind, bindings, value, applies_to, required, position, options, parent_id) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)")
        .bind(id).bind(dashboard_id).bind(input.label.trim()).bind(serde_json::to_value(input.kind).map_err(|_| AppError::internal("筛选类型无法序列化"))?.as_str())
        .bind(json!(input.bindings)).bind(input.value).bind(json!(input.applies_to)).bind(input.required).bind(input.position.unwrap_or(position)).bind(input.options.map(|v| json!(v))).bind(input.parent_id)
        .execute(&mut *tx).await.map_err(db_error)?;
    validate_tree(&mut tx, dashboard_id).await?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(
            crate::audit::action::CREATE,
            crate::audit::target::DASHBOARD_FILTER,
        )
        .base(Some(dash.base_id))
        .of(Some(id))
        .in_dashboard(dashboard_id)
        .named(input.label.trim())
        .after(serde_json::json!({ "kind": input.kind, "label": input.label.trim() })),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    get(meta, id).await
}

pub async fn patch(
    meta: &PgPool,
    id: Uuid,
    patch: FilterPatch,
) -> Result<DashboardFilter, AppError> {
    let current = get(meta, id).await?;
    let dash = crate::dashboards::get(meta, current.dashboard_id).await?;
    let input = FilterInput {
        label: patch.label.unwrap_or(current.label),
        kind: patch.kind.unwrap_or(current.kind),
        bindings: patch.bindings.unwrap_or(current.bindings),
        value: match patch.value {
            Maybe::Skip => current.value,
            Maybe::Set(v) => v,
        },
        options: match patch.options {
            Maybe::Skip => current.options,
            Maybe::Set(v) => v,
        },
        applies_to: patch.applies_to.unwrap_or(current.applies_to),
        parent_id: match patch.parent_id {
            Maybe::Skip => current.parent_id,
            Maybe::Set(v) => v,
        },
        required: patch.required.unwrap_or(current.required),
        position: patch.position.or(Some(current.position)),
    };
    validate(meta, dash.base_id, &input).await?;
    validate_scope(meta, current.dashboard_id, &input.applies_to).await?;
    let kind =
        serde_json::to_value(input.kind).map_err(|_| AppError::internal("筛选类型无法序列化"))?;
    let mut tx = meta.begin().await.map_err(db_error)?;
    lock_dashboard(&mut tx, current.dashboard_id).await?;
    sqlx::query("UPDATE mt_meta.dashboard_filter SET label=$2, kind=$3, bindings=$4, value=$5, applies_to=$6, required=$7, position=$8, updated_at=$9, options=$10, parent_id=$11 WHERE id=$1 AND deleted_at IS NULL")
        .bind(id).bind(input.label.trim()).bind(kind.as_str()).bind(json!(input.bindings)).bind(input.value)
        .bind(json!(input.applies_to)).bind(input.required).bind(input.position).bind(time::now_ms()).bind(input.options.map(|v| json!(v))).bind(input.parent_id)
        .execute(&mut *tx).await.map_err(db_error)?;
    validate_tree(&mut tx, current.dashboard_id).await?;
    tx.commit().await.map_err(db_error)?;
    get(meta, id).await
}

pub async fn delete(meta: &PgPool, id: Uuid) -> Result<DashboardFilter, AppError> {
    let current = get(meta, id).await?;
    let mut tx = meta.begin().await.map_err(db_error)?;
    lock_dashboard(&mut tx, current.dashboard_id).await?;
    sqlx::query("UPDATE mt_meta.dashboard_filter SET deleted_at=$2, updated_at=$2 WHERE id=$1 AND deleted_at IS NULL")
        .bind(id).bind(time::now_ms()).execute(&mut *tx).await.map_err(db_error)?;
    validate_tree(&mut tx, current.dashboard_id).await?;
    tx.commit().await.map_err(db_error)?;
    Ok(current)
}

type AnchorKey = (Uuid, Uuid, String, bool);
type AnchorCache = Mutex<HashMap<AnchorKey, (Instant, Option<NaiveDate>)>>;
static ANCHORS: OnceLock<AnchorCache> = OnceLock::new();

async fn anchor(
    data: &PgPool,
    table: Uuid,
    field: &FieldDef,
    tz: Tz,
    last: bool,
) -> Result<Option<NaiveDate>, AppError> {
    let key = (table, field.id, tz.name().to_string(), last);
    let cache = ANCHORS.get_or_init(Default::default);
    if let Some((at, v)) = cache.lock().expect("anchor cache").get(&key).copied()
        && at.elapsed() < Duration::from_secs(60)
    {
        return Ok(v);
    }
    let expr = match field.ty {
        FieldType::Date => "NULLIF(data->>$2, '')::date".to_string(),
        FieldType::DateTime => {
            "(NULLIF(data->>$2, '')::timestamptz AT TIME ZONE $3)::date".to_string()
        }
        FieldType::CreatedAt => "(created_at AT TIME ZONE $3)::date".to_string(),
        FieldType::UpdatedAt => "(updated_at AT TIME ZONE $3)::date".to_string(),
        _ => return Err(binding_error("日期字段类型已变更")),
    };
    let agg = if last { "max" } else { "min" };
    // 参数始终有类型，包含系统日期字段的情形。
    let sql = format!(
        "SELECT {agg}({expr}) FROM mt_data.record WHERE table_id=$1 AND deleted_at IS NULL AND ($2::text IS NOT NULL) AND ($3::text IS NOT NULL)"
    );
    let result: Option<NaiveDate> = sqlx::query_scalar(&sql)
        .bind(table)
        .bind(&field.key)
        .bind(tz.name())
        .fetch_one(data)
        .await
        .map_err(db_error)?;
    let mut entries = cache.lock().expect("anchor cache");
    if entries.len() >= 2048 {
        entries.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(60));
    }
    if entries.len() < 2048 {
        entries.insert(key, (Instant::now(), result));
    }
    Ok(result)
}

pub type FilterState = BTreeMap<Uuid, Value>;

#[derive(Default)]
pub struct Effective {
    pub filter: Option<FilterGroup>,
    pub grain: Option<mt_core::stats::Granularity>,
    pub not_filtered: Option<Value>,
    pub needs_value: Option<Value>,
}

pub struct FilterContext<'a> {
    pub data: &'a PgPool,
    pub filters: &'a [DashboardFilter],
    pub state: &'a FilterState,
    pub names: &'a HashMap<Uuid, HashMap<String, String>>,
    pub tz: Tz,
    pub scope: &'a Scope,
}

async fn visible_anchor(
    ctx: &FilterContext<'_>,
    table: Uuid,
    field: &FieldDef,
    fields: &[FieldDef],
    last: bool,
) -> Result<Option<NaiveDate>, AppError> {
    if ctx.scope.table(table).is_all() && field.ty != FieldType::Formula {
        return anchor(ctx.data, table, field, ctx.tz, last).await;
    }
    // 权限受限时，锚点也只从可见记录计算，避免暴露隐藏记录的日期。
    use mt_core::stats::{AggFn, Aggregate, StatsQuery};
    let schema = mt_core::record::TableSchema::new(table, fields.to_vec());
    let q = StatsQuery {
        aggregates: vec![Aggregate {
            field_id: field.id,
            func: if last { AggFn::Latest } else { AggFn::Earliest },
        }],
        ..StatsQuery::default()
    };
    let groups =
        crate::stats::stats_in(ctx.data, &schema, &q, None, ctx.tz, ctx.scope.table(table)).await?;
    let value = groups
        .first()
        .and_then(|g| g.values.get("0"))
        .and_then(Option::as_ref)
        .and_then(Value::as_str);
    Ok(value.and_then(|s| {
        if field.value_type() == FieldType::Date {
            NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
        } else {
            DateTime::parse_from_rfc3339(s)
                .ok()
                .map(|d| d.with_timezone(&ctx.tz).date_naive())
        }
    }))
}

fn no_matches(field_id: Uuid) -> FilterNode {
    FilterNode::Group(FilterGroup {
        conj: Conj::And,
        children: vec![
            FilterNode::Rule(FilterRule {
                field_id: field_id.to_string(),
                op: FilterOp::IsEmpty,
                value: None,
                value2: None,
            }),
            FilterNode::Rule(FilterRule {
                field_id: field_id.to_string(),
                op: FilterOp::IsNotEmpty,
                value: None,
                value2: None,
            }),
        ],
    })
}

pub async fn select_names(
    meta: &PgPool,
    filters: &[DashboardFilter],
    scope: &Scope,
) -> Result<HashMap<Uuid, HashMap<String, String>>, AppError> {
    let mut names = HashMap::new();
    for f in filters.iter().filter(|f| f.kind == FilterKind::Select) {
        let mut choices = HashMap::new();
        for (&table, &field) in &f.bindings {
            if scope.table(table).hides(field) {
                continue;
            }
            let table = match crate::tables::get(meta, table).await {
                Ok(table) => table,
                Err(e) if e.code == mt_core::error::ErrorCode::ResourceNotFound => continue,
                Err(e) => return Err(e),
            };
            if let Some(field) = table.fields.iter().find(|x| x.id == field) {
                choices.extend(
                    field
                        .choices()
                        .iter()
                        .map(|c| (c.id.clone(), c.name.clone())),
                );
            }
        }
        names.insert(f.id, choices);
    }
    Ok(names)
}

pub async fn effective(
    ctx: &FilterContext<'_>,
    widget_id: Uuid,
    table_id: Uuid,
    fields: &[FieldDef],
    grain_eligible: bool,
) -> Result<Effective, AppError> {
    let mut out = Effective::default();
    let mut children = Vec::new();
    for f in ctx.filters {
        let requested = ctx
            .state
            .get(&f.id)
            .unwrap_or(f.value.as_ref().unwrap_or(&Value::Null));
        let value = if value_allowed(f.kind, f.options.as_deref(), requested) {
            requested
        } else {
            f.value.as_ref().unwrap_or(&Value::Null)
        };
        validate_value(f.kind, Some(value))?;
        let empty = value.is_null()
            || (f.kind == FilterKind::Select
                && value["values"].as_array().is_some_and(Vec::is_empty));
        if empty && !f.required {
            continue;
        }
        let status = |reason: &str| json!({"reason":reason,"filterId":f.id,"filterLabel":f.label});
        if !f.applies_to.includes(widget_id) {
            if out.not_filtered.is_none() {
                out.not_filtered = Some(status("excluded"));
            }
            continue;
        }
        if f.kind == FilterKind::TimeGrain {
            if !grain_eligible {
                out.not_filtered = Some(status("noGrain"));
                continue;
            }
            if value.is_null() {
                if f.required {
                    out.needs_value = Some(json!({"filterId":f.id,"filterLabel":f.label}));
                }
            } else {
                let v: GrainValue = serde_json::from_value(value.clone())
                    .map_err(|_| invalid("value", "粒度格式不正确"))?;
                out.grain = Some(v.grain);
            }
            continue;
        }
        let Some(field_id) = f.bindings.get(&table_id) else {
            if out
                .not_filtered
                .as_ref()
                .is_none_or(|v| v["reason"] == "excluded")
            {
                out.not_filtered = Some(status("noDateField"));
            }
            continue;
        };
        if ctx.scope.table(table_id).hides(*field_id) {
            return Err(AppError::new(
                mt_core::error::ErrorCode::FilterFieldUnknown,
                "筛选字段不存在",
            ));
        }
        let field = fields.iter().find(|x| x.id == *field_id).ok_or_else(|| {
            AppError::new(
                mt_core::error::ErrorCode::FilterFieldUnknown,
                "筛选字段不存在",
            )
        })?;
        if value.is_null()
            || (f.kind == FilterKind::Select
                && value["values"].as_array().is_some_and(Vec::is_empty))
        {
            if f.required {
                out.needs_value = Some(json!({"filterId":f.id,"filterLabel":f.label}));
            }
            continue;
        }
        let rule = match f.kind {
            FilterKind::Date => {
                if !field.value_type().is_date() {
                    return Err(binding_error("日期字段类型已变更"));
                }
                let v: DateValue = serde_json::from_value(value.clone())
                    .map_err(|_| invalid("value", "日期格式不正确"))?;
                let today = Utc::now().with_timezone(&ctx.tz).date_naive();
                let a = match v {
                    DateValue::Relative {
                        anchor: Anchor::LastDateInData | Anchor::FirstDateInData,
                        ..
                    } => {
                        let last = matches!(
                            v,
                            DateValue::Relative {
                                anchor: Anchor::LastDateInData,
                                ..
                            }
                        );
                        let Some(d) = visible_anchor(ctx, table_id, field, fields, last).await?
                        else {
                            children.push(no_matches(field.id));
                            continue;
                        };
                        d
                    }
                    _ => today,
                };
                let (from, to) = date_range(&v, a, Utc::now(), ctx.tz)?;
                FilterNode::Rule(date_range_filter(field, from, to, ctx.tz)?)
            }
            FilterKind::Select => {
                if !matches!(field.ty, FieldType::SingleSelect | FieldType::MultiSelect) {
                    return Err(binding_error("选项字段类型已变更"));
                }
                let v: SelectValue = serde_json::from_value(value.clone())
                    .map_err(|_| invalid("value", "选项格式不正确"))?;
                // 跨表选项以名称对应，优先匹配本字段的原始 ID。
                let names: Vec<String> = v
                    .values
                    .iter()
                    .filter_map(|id| ctx.names.get(&f.id)?.get(id).cloned())
                    .collect();
                let ids: Vec<String> = field
                    .choices()
                    .iter()
                    .filter(|c| v.values.contains(&c.id) || names.contains(&c.name))
                    .map(|c| c.id.clone())
                    .collect();
                if ids.is_empty() {
                    FilterNode::Group(FilterGroup {
                        conj: Conj::And,
                        children: vec![
                            FilterNode::Rule(FilterRule {
                                field_id: field.id.to_string(),
                                op: FilterOp::IsEmpty,
                                value: None,
                                value2: None,
                            }),
                            FilterNode::Rule(FilterRule {
                                field_id: field.id.to_string(),
                                op: FilterOp::IsNotEmpty,
                                value: None,
                                value2: None,
                            }),
                        ],
                    })
                } else {
                    FilterNode::Rule(FilterRule {
                        field_id: field.id.to_string(),
                        op: if field.ty == FieldType::SingleSelect {
                            FilterOp::In
                        } else {
                            FilterOp::Contains
                        },
                        value: Some(json!(ids)),
                        value2: None,
                    })
                }
            }
            FilterKind::TimeGrain => unreachable!(),
        };
        children.push(rule);
    }
    if !children.is_empty() {
        out.filter = Some(FilterGroup {
            conj: Conj::And,
            children,
        });
    }
    Ok(out)
}

pub fn merge(base: Option<FilterGroup>, global: Option<FilterGroup>) -> Option<FilterGroup> {
    FilterGroup::intersect([base, global].map(|f| f.filter(|g| !g.children.is_empty())))
}
