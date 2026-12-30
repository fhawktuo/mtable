//! 仪表盘（Base 下与表平级）：仪表盘 / 组件的增改删、布局，以及取数。
//!
//! 使用运行时查询，避免编译时依赖新表。
//! 取数时每个组件**单独**算：一个组件的数据源坏了（表删了、字段改了类型）只让它自己报错。

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use mt_core::dashboard::{
    ChartSort, CreateDashboard, CreateWidget, DEFAULT_CHART_POINTS, DEFAULT_TABLE_ROWS, Dashboard,
    GroupStat, LayoutItem, MAX_CHART_POINTS, MAX_TABLE_ROWS, MetricAggregate, PatchDashboard,
    PatchWidget, PivotData, Point, Widget, WidgetData, WidgetError, WidgetSource, WidgetType,
};
use mt_core::error::AppError;
use mt_core::field::{FieldDef, FieldOptions, NumberDisplay, NumberFormat, invalid};
use mt_core::meta::Table;
use mt_core::new_id;
use mt_core::query::{Maybe, RecordQuery, SortItem};
use mt_core::record::TableSchema;
use mt_core::scope::Scope;
use mt_core::stats::{
    AggFn, Granularity, GroupBy, GroupByOrId, GroupByParam, StatsQuery, drill_filter, iter_buckets,
};
use mt_core::time;
use serde_json::{Value, json};
use sqlx::postgres::PgPool;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::dashboard_filters::{self, FilterContext, FilterState};
use crate::error::{db_error, duplicate, not_found};

const DASH_COLS: &str = "id, base_id, name, position, created_at, updated_at";
const WIDGET_COLS: &str =
    "id, dashboard_id, type AS ty, title, source, layout, created_at, updated_at";

#[derive(Debug, sqlx::FromRow)]
struct DashboardRow {
    id: Uuid,
    base_id: Uuid,
    name: String,
    position: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl DashboardRow {
    fn into_dash(self) -> Dashboard {
        Dashboard {
            id: self.id,
            base_id: self.base_id,
            name: self.name,
            position: self.position,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

#[derive(Debug, sqlx::FromRow)]
struct WidgetRow {
    id: Uuid,
    dashboard_id: Uuid,
    ty: String,
    title: String,
    source: Value,
    layout: Value,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl WidgetRow {
    fn into_widget(self) -> Result<Widget, AppError> {
        let ty = WidgetType::parse(&self.ty)
            .ok_or_else(|| AppError::internal(format!("不认识的组件类型 {}", self.ty)))?;
        Ok(Widget {
            id: self.id,
            dashboard_id: self.dashboard_id,
            ty,
            title: self.title,
            source: self.source,
            layout: serde_json::from_value(self.layout)
                .map_err(|e| AppError::internal(format!("组件布局损坏：{e}")))?,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

fn corrupt(what: &str, e: impl std::error::Error) -> AppError {
    AppError::internal(format!("{what}：元数据损坏或无法序列化（{e}）"))
}

// ───────────── 仪表盘 ─────────────

pub async fn list(meta: &PgPool, base_id: Uuid) -> Result<Vec<Dashboard>, AppError> {
    let sql = format!(
        "SELECT {DASH_COLS} FROM mt_meta.dashboard WHERE base_id = $1 AND deleted_at IS NULL \
         ORDER BY position ASC, id ASC"
    );
    sqlx::query_as::<_, DashboardRow>(&sql)
        .bind(base_id)
        .fetch_all(meta)
        .await
        .map_err(db_error)?
        .into_iter()
        .map(|r| Ok(r.into_dash()))
        .collect()
}

pub async fn get(meta: &PgPool, id: Uuid) -> Result<Dashboard, AppError> {
    let sql =
        format!("SELECT {DASH_COLS} FROM mt_meta.dashboard WHERE id = $1 AND deleted_at IS NULL");
    Ok(sqlx::query_as::<_, DashboardRow>(&sql)
        .bind(id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("仪表盘"))?
        .into_dash())
}

/// 锁仪表盘行（组件的增删改排都要先锁住父行，免得和「删仪表盘」交错）。
async fn lock_dashboard(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<Dashboard, AppError> {
    let sql = format!(
        "SELECT {DASH_COLS} FROM mt_meta.dashboard WHERE id = $1 AND deleted_at IS NULL FOR UPDATE"
    );
    Ok(sqlx::query_as::<_, DashboardRow>(&sql)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("仪表盘"))?
        .into_dash())
}

async fn next_dashboard_position(
    tx: &mut Transaction<'_, Postgres>,
    base_id: Uuid,
) -> Result<i64, AppError> {
    let pos: Option<i64> = sqlx::query_scalar(
        "SELECT COALESCE(MAX(position), 0) + 1024 FROM mt_meta.dashboard WHERE base_id = $1 AND deleted_at IS NULL",
    )
    .bind(base_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(pos.unwrap_or(0))
}

pub async fn create(
    meta: &PgPool,
    base_id: Uuid,
    user: Uuid,
    input: CreateDashboard,
) -> Result<Dashboard, AppError> {
    let name = input.validate()?;
    let mut tx = meta.begin().await.map_err(db_error)?;
    sqlx::query("SELECT id FROM mt_meta.base WHERE id = $1 AND deleted_at IS NULL FOR UPDATE")
        .bind(base_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("数据空间"))?;
    let now = time::now_ms();
    let dash = Dashboard {
        id: new_id(),
        base_id,
        name,
        position: next_dashboard_position(&mut tx, base_id).await?,
        created_at: now,
        updated_at: now,
    };
    duplicate(
        "name",
        "同一数据空间下已有同名的仪表盘",
        sqlx::query(
            "INSERT INTO mt_meta.dashboard (id, base_id, name, position, created_by, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $6)",
        )
        .bind(dash.id)
        .bind(base_id)
        .bind(&dash.name)
        .bind(dash.position)
        .bind(user)
        .bind(now)
        .execute(&mut *tx)
        .await,
    )?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(
            crate::audit::action::CREATE,
            crate::audit::target::DASHBOARD,
        )
        .base(Some(base_id))
        .of(Some(dash.id))
        .named(dash.name.clone()),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(dash)
}

pub async fn patch(meta: &PgPool, id: Uuid, patch: PatchDashboard) -> Result<Dashboard, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let current = lock_dashboard(&mut tx, id).await?;
    let name = patch.apply_name(&current.name)?;
    let now = time::now_ms();
    duplicate(
        "name",
        "同一数据空间下已有同名的仪表盘",
        sqlx::query("UPDATE mt_meta.dashboard SET name = $2, updated_at = $3 WHERE id = $1")
            .bind(id)
            .bind(&name)
            .bind(now)
            .execute(&mut *tx)
            .await,
    )?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(
            crate::audit::action::UPDATE,
            crate::audit::target::DASHBOARD,
        )
        .base(Some(current.base_id))
        .of(Some(id))
        .named(name.clone())
        .before(serde_json::json!({ "name": current.name }))
        .after(serde_json::json!({ "name": name })),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    get(meta, id).await
}

pub async fn delete(meta: &PgPool, id: Uuid) -> Result<(), AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let current = lock_dashboard(&mut tx, id).await?;
    soft_delete(&mut tx, &[id], time::now_ms()).await?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(
            crate::audit::action::DELETE,
            crate::audit::target::DASHBOARD,
        )
        .base(Some(current.base_id))
        .of(Some(id))
        .named(current.name.clone()),
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

/// 软删仪表盘及其全部组件（Base 删除时在 Base 的事务里调用）。
pub async fn soft_delete_by_base(
    tx: &mut Transaction<'_, Postgres>,
    base_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE mt_meta.dashboard_filter SET deleted_at=$2, updated_at=$2 WHERE deleted_at IS NULL \
         AND dashboard_id IN (SELECT id FROM mt_meta.dashboard WHERE base_id=$1)",
    )
    .bind(base_id)
    .bind(now)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "UPDATE mt_meta.dashboard_widget SET deleted_at = $2, updated_at = $2 \
         WHERE deleted_at IS NULL AND dashboard_id IN (SELECT id FROM mt_meta.dashboard WHERE base_id = $1)",
    )
    .bind(base_id)
    .bind(now)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "UPDATE mt_meta.dashboard SET deleted_at = $2, updated_at = $2 WHERE deleted_at IS NULL AND base_id = $1",
    )
    .bind(base_id)
    .bind(now)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

async fn soft_delete(
    tx: &mut Transaction<'_, Postgres>,
    ids: &[Uuid],
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    sqlx::query("UPDATE mt_meta.dashboard_filter SET deleted_at=$2, updated_at=$2 WHERE deleted_at IS NULL AND dashboard_id = ANY($1)")
        .bind(ids).bind(now).execute(&mut **tx).await.map_err(db_error)?;
    sqlx::query(
        "UPDATE mt_meta.dashboard_widget SET deleted_at = $2, updated_at = $2 \
         WHERE deleted_at IS NULL AND dashboard_id = ANY($1)",
    )
    .bind(ids)
    .bind(now)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "UPDATE mt_meta.dashboard SET deleted_at = $2, updated_at = $2 WHERE deleted_at IS NULL AND id = ANY($1)",
    )
    .bind(ids)
    .bind(now)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

// ───────────── 组件 ─────────────

pub async fn list_widgets(meta: &PgPool, dashboard_id: Uuid) -> Result<Vec<Widget>, AppError> {
    let sql = format!(
        "SELECT {WIDGET_COLS} FROM mt_meta.dashboard_widget \
         WHERE dashboard_id = $1 AND deleted_at IS NULL ORDER BY position ASC, id ASC"
    );
    sqlx::query_as::<_, WidgetRow>(&sql)
        .bind(dashboard_id)
        .fetch_all(meta)
        .await
        .map_err(db_error)?
        .into_iter()
        .map(WidgetRow::into_widget)
        .collect()
}

pub async fn get_widget(meta: &PgPool, id: Uuid) -> Result<Widget, AppError> {
    let sql = format!(
        "SELECT {WIDGET_COLS} FROM mt_meta.dashboard_widget WHERE id = $1 AND deleted_at IS NULL"
    );
    sqlx::query_as::<_, WidgetRow>(&sql)
        .bind(id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("组件"))?
        .into_widget()
}

async fn next_widget_position(
    tx: &mut Transaction<'_, Postgres>,
    dashboard_id: Uuid,
) -> Result<i64, AppError> {
    let pos: Option<i64> = sqlx::query_scalar(
        "SELECT COALESCE(MAX(position), 0) + 1024 FROM mt_meta.dashboard_widget WHERE dashboard_id = $1 AND deleted_at IS NULL",
    )
    .bind(dashboard_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(pos.unwrap_or(0))
}

pub async fn create_widget(
    meta: &PgPool,
    dashboard_id: Uuid,
    input: CreateWidget,
) -> Result<Widget, AppError> {
    let (ty, title, source, layout) = input.build()?;
    let mut tx = meta.begin().await.map_err(db_error)?;
    lock_dashboard(&mut tx, dashboard_id).await?;
    let now = time::now_ms();
    let position = next_widget_position(&mut tx, dashboard_id).await?;
    let widget = Widget {
        id: new_id(),
        dashboard_id,
        ty,
        title,
        source,
        layout,
        created_at: now,
        updated_at: now,
    };
    sqlx::query(
        "INSERT INTO mt_meta.dashboard_widget \
           (id, dashboard_id, type, title, source, layout, position, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8)",
    )
    .bind(widget.id)
    .bind(dashboard_id)
    .bind(widget.ty.as_str())
    .bind(&widget.title)
    .bind(&widget.source)
    .bind(serde_json::to_value(widget.layout).map_err(|e| corrupt("组件布局", e))?)
    .bind(position)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(
            crate::audit::action::CREATE,
            crate::audit::target::DASHBOARD_WIDGET,
        )
        .of(Some(widget.id))
        .in_dashboard(dashboard_id)
        .named(widget.title.clone())
        .after(serde_json::json!({ "type": widget.ty, "title": widget.title })),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(widget)
}

pub async fn patch_widget(meta: &PgPool, id: Uuid, patch: PatchWidget) -> Result<Widget, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let current = {
        let sql = format!(
            "SELECT {WIDGET_COLS} FROM mt_meta.dashboard_widget WHERE id = $1 AND deleted_at IS NULL FOR UPDATE"
        );
        sqlx::query_as::<_, WidgetRow>(&sql)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .ok_or_else(|| not_found("组件"))?
            .into_widget()?
    };
    let title = patch.apply_title(&current.title)?;
    let source = patch.apply_source(current.ty)?;
    let layout = patch.layout.unwrap_or(current.layout);
    layout.validate("layout")?;
    let now = time::now_ms();
    sqlx::query(
        "UPDATE mt_meta.dashboard_widget SET title = $2, source = $3, layout = $4, updated_at = $5 WHERE id = $1",
    )
    .bind(id)
    .bind(&title)
    .bind(source.as_ref().unwrap_or(&current.source))
    .bind(serde_json::to_value(layout).map_err(|e| corrupt("组件布局", e))?)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    get_widget(meta, id).await
}

pub async fn delete_widget(meta: &PgPool, id: Uuid) -> Result<(), AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let sql = format!(
        "SELECT {WIDGET_COLS} FROM mt_meta.dashboard_widget WHERE id = $1 AND deleted_at IS NULL FOR UPDATE"
    );
    let widget = sqlx::query_as::<_, WidgetRow>(&sql)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("组件"))?;
    sqlx::query(
        "UPDATE mt_meta.dashboard_widget SET deleted_at = $2, updated_at = $2 WHERE id = $1",
    )
    .bind(id)
    .bind(time::now_ms())
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(
            crate::audit::action::DELETE,
            crate::audit::target::DASHBOARD_WIDGET,
        )
        .of(Some(id))
        .in_dashboard(widget.dashboard_id)
        .named(widget.title),
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

/// 整体保存布局：必须恰好带上全部组件。顺序（position）按数组顺序重排。
pub async fn set_layout(
    meta: &PgPool,
    dashboard_id: Uuid,
    items: Vec<LayoutItem>,
) -> Result<Vec<Widget>, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    lock_dashboard(&mut tx, dashboard_id).await?;
    let live = {
        let sql = format!(
            "SELECT {WIDGET_COLS} FROM mt_meta.dashboard_widget \
             WHERE dashboard_id = $1 AND deleted_at IS NULL ORDER BY position ASC, id ASC"
        );
        sqlx::query_as::<_, WidgetRow>(&sql)
            .bind(dashboard_id)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?
    };
    let mut have: Vec<Uuid> = live.iter().map(|w| w.id).collect();
    have.sort();
    let mut given: Vec<Uuid> = items.iter().map(|i| i.id).collect();
    given.sort();
    if given != have {
        return Err(invalid("layout", "必须恰好带上这个仪表盘的全部组件"));
    }
    let now = time::now_ms();
    for (i, item) in items.iter().enumerate() {
        item.layout.validate("layout")?;
        sqlx::query(
            "UPDATE mt_meta.dashboard_widget SET layout = $2, position = $3, updated_at = $4 WHERE id = $1",
        )
        .bind(item.id)
        .bind(serde_json::to_value(item.layout).map_err(|e| corrupt("组件布局", e))?)
        .bind((i as i64 + 1) * 1024)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;
    list_widgets(meta, dashboard_id).await
}

// ───────────── 取数 ─────────────

fn chart_limit(n: Option<u64>) -> u64 {
    n.unwrap_or(DEFAULT_CHART_POINTS).min(MAX_CHART_POINTS)
}

fn agg_of(g: &GroupStat) -> Option<&Value> {
    g.values.get("0")?.as_ref()
}

fn points_for(groups: &[GroupStat], index: usize) -> Vec<Point> {
    let key = index.to_string();
    groups
        .iter()
        .map(|g| Point {
            key: g.key.clone(),
            label: g.label.clone(),
            color: g.color.clone(),
            filter: g.filter.clone(),
            count: g.count,
            agg: g.values.get(&key).cloned().flatten(),
        })
        .collect()
}

/// 只按主指标排序、截断一次，所有指标共享相同的分类（包括空选项）。
fn ranked_groups(
    mut groups: Vec<GroupStat>,
    sort: Option<ChartSort>,
    limit: Option<u64>,
    dated: bool,
) -> Vec<GroupStat> {
    // 日期粒度固定按键升序（stats 已排好），别的排序方式都不理
    if !dated {
        let mode = sort.unwrap_or_default();
        groups.sort_by(|a, b| {
            a.key
                .is_none()
                .cmp(&b.key.is_none())
                .then_with(|| match mode {
                    ChartSort::ValueDesc | ChartSort::ValueAsc => {
                        // 稳定排序，平局沿用统计分组顺序（选项按字段配置）。
                        cmp_agg(agg_of(a), agg_of(b), mode == ChartSort::ValueDesc)
                    }
                    ChartSort::Label => a.label.cmp(&b.label),
                    ChartSort::Key => a.key.cmp(&b.key),
                })
        });
        let n = chart_limit(limit) as usize;
        groups.truncate(n);
    }
    groups
}

/// 按横轴、系列字段与汇总项组合取数，保留每个点的下钻条件。
struct ChartSeriesOptions<'a> {
    dated: bool,
    from: Option<&'a str>,
    to: Option<&'a str>,
    tz: Tz,
    axis_order: Option<&'a std::collections::HashMap<Option<String>, usize>>,
}

struct ChartSeriesGroup {
    dimensions: Vec<mt_core::dashboard::GroupStat>,
    points: Vec<Point>,
    count: i64,
    aggregate_index: usize,
}

async fn chart_series(
    data: &PgPool,
    schema: &TableSchema,
    query: &StatsQuery,
    group_by: &GroupBy,
    scope: &Scope,
    options: ChartSeriesOptions<'_>,
) -> Result<Value, AppError> {
    let ChartSeriesOptions {
        dated,
        from,
        to,
        tz,
        axis_order,
    } = options;
    let groups = crate::stats::chart_groups_in(data, schema, query, tz, scope).await?;
    let mut indexes = std::collections::HashMap::<(Vec<Option<String>>, usize), usize>::new();
    let mut series: Vec<ChartSeriesGroup> = Vec::new();
    for group in groups {
        let Some(axis) = group.dimensions.first() else {
            continue;
        };
        if axis_order.is_some_and(|order| !order.contains_key(&axis.key)) {
            continue;
        }
        let dims = group.dimensions[1..].to_vec();
        for (aggregate_index, value) in group.values.into_iter().enumerate() {
            let key = (
                dims.iter().map(|d| d.key.clone()).collect(),
                aggregate_index,
            );
            let index = *indexes.entry(key).or_insert_with(|| {
                series.push(ChartSeriesGroup {
                    dimensions: dims.clone(),
                    points: Vec::new(),
                    count: 0,
                    aggregate_index,
                });
                series.len() - 1
            });
            series[index].points.push(Point {
                key: axis.key.clone(),
                label: axis.label.clone(),
                color: axis.color.clone(),
                filter: axis.filter.clone(),
                count: group.count,
                agg: value,
            });
            series[index].count += group.count;
        }
    }
    series.sort_by(|a, b| {
        let key = |s: &ChartSeriesGroup| {
            serde_json::to_string(&s.dimensions.iter().map(|d| &d.key).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        b.count
            .cmp(&a.count)
            .then_with(|| key(a).cmp(&key(b)))
            .then_with(|| a.aggregate_index.cmp(&b.aggregate_index))
    });
    let total = series.len();
    series.truncate(50);
    let buckets = if dated {
        chart_buckets(
            group_by.granularity.unwrap_or_default(),
            from,
            to,
            series
                .iter()
                .flat_map(|s| s.points.iter().filter_map(|p| p.key.as_deref())),
        )?
    } else {
        Vec::new()
    };
    let mut out = Vec::new();
    for group in series {
        let mut points = group.points;
        if let Some(order) = axis_order {
            points.sort_by_key(|p| order[&p.key]);
        }
        let points = if dated {
            fill_buckets(
                schema,
                group_by,
                points,
                &buckets,
                tz,
                query.aggregates[group.aggregate_index].func,
            )?
        } else {
            points
        };
        out.push(json!({ "dimensions": group.dimensions, "aggregateIndex": group.aggregate_index, "points": points }));
    }
    Ok(json!({ "points": [], "series": out, "seriesTotal": total }))
}

/// 最早和最晚日期由统计层返回 ISO 文本。降序只反转有效值之间的比较，空值始终排后。
fn cmp_agg(a: Option<&Value>, b: Option<&Value>, descending: bool) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let order = match (a, b) {
        (Some(Value::String(x)), Some(Value::String(y))) => {
            match (time::parse(x), time::parse(y)) {
                (Some(left), Some(right)) => left.cmp(&right),
                _ => x.cmp(y), // YYYY-MM-DD
            }
        }
        (Some(x), Some(y)) => x
            .as_f64()
            .partial_cmp(&y.as_f64())
            .unwrap_or(Ordering::Equal),
        (Some(_), None) => return Ordering::Less,
        (None, Some(_)) => return Ordering::Greater,
        (None, None) => return Ordering::Equal,
    };
    if descending { order.reverse() } else { order }
}

/// 同一张图的所有系列共用一条日期轴。只指定一端时，另一端取数据边界；
/// 若没有交集则没有日期桶。显式给出两端时仍由 iter_buckets 校验区间。
fn chart_buckets<'a>(
    gran: Granularity,
    from: Option<&str>,
    to: Option<&str>,
    keys: impl Iterator<Item = &'a str> + Clone,
) -> Result<Vec<String>, AppError> {
    if let (Some(start), Some(end)) = (from, to) {
        return iter_buckets(gran, start, end);
    }
    let start = from.or_else(|| keys.clone().min());
    let end = to.or_else(|| keys.max());
    match (start, end) {
        (Some(start), Some(end)) if gran.normalize_key(start) <= gran.normalize_key(end) => {
            iter_buckets(gran, start, end)
        }
        _ => Ok(Vec::new()),
    }
}

/// 折线 / 面积：按日期轴补齐空桶。
fn fill_buckets(
    schema: &TableSchema,
    group_by: &GroupBy,
    points: Vec<Point>,
    buckets: &[String],
    tz: Tz,
    func: AggFn,
) -> Result<Vec<Point>, AppError> {
    let Some(gran) = group_by.granularity else {
        return Ok(points);
    };
    let f = schema
        .get(group_by.field_id)
        .ok_or_else(|| invalid("source.groupBy.fieldId", "分组字段不存在"))?;
    // 空日期单列展示，不参与定界，显式区间外的日期不能重新追加到末尾。
    let mut missing = Vec::new();
    let mut by_key = std::collections::BTreeMap::new();
    for point in points {
        if let Some(key) = point.key.clone() {
            by_key.insert(key, point);
        } else {
            missing.push(point);
        }
    }
    let mut effective = f.clone();
    effective.ty = f.value_type();
    let mut out = Vec::with_capacity(buckets.len());
    for k in buckets {
        let p = by_key.remove(k).unwrap_or_else(|| Point {
            filter: drill_filter(
                &effective,
                mt_core::stats::KeyKind::Text,
                Some(gran),
                Some(k),
                tz,
            )
            .ok(),
            key: Some(k.clone()),
            label: Some(k.clone()),
            color: None,
            count: 0,
            // 空桶：求和、计数这些是 0（线不断），平均、最值这些没有定义是 null
            agg: func.empty_is_zero().then(|| json!(0)),
        });
        out.push(p);
    }
    out.extend(missing);
    Ok(out)
}

pub(crate) fn stats_query(
    filter: Option<mt_core::query::FilterGroup>,
    group_by: Vec<GroupBy>,
    aggregates: Vec<mt_core::stats::Aggregate>,
) -> StatsQuery {
    StatsQuery {
        aggregates,
        group_by: group_by.into_iter().map(GroupByOrId).collect(),
        filter: Maybe::Set(filter),
        time_zone: None,
    }
}

/// 公开报告只投影显示用的数值选项，不能序列化整个字段（可能含公式、关联和筛选）。
fn own_number_display(field: &FieldDef) -> Option<NumberDisplay> {
    match &field.options {
        FieldOptions::Number {
            precision,
            format,
            symbol,
            max,
        } => Some(NumberDisplay {
            format: format.unwrap_or(NumberFormat::Number),
            precision: *precision,
            symbol: symbol.clone(),
            max: *max,
        }),
        FieldOptions::Formula { display, .. }
        | FieldOptions::Rollup { display, .. }
        | FieldOptions::ConditionalRollup { display, .. } => display.clone(),
        _ => None,
    }
}

/// 汇总仅继承发布人可见的数值来源。被隐藏、删除或失效的来源退回普通数字。
async fn report_number_display(
    meta: &PgPool,
    base_id: Uuid,
    schema: &TableSchema,
    scope: &Scope,
    field: &FieldDef,
) -> Option<NumberDisplay> {
    if let Some(own) = own_number_display(field) {
        return Some(own);
    }
    let (table_id, field_id) = match &field.options {
        FieldOptions::Rollup {
            link_field_id,
            target_field_id,
            agg,
            ..
        } if agg.is_numeric() => (
            schema.get(*link_field_id)?.link_options()?.0,
            *target_field_id,
        ),
        FieldOptions::ConditionalRollup {
            table_id,
            target_field_id,
            agg,
            ..
        } if agg.is_numeric() => (*table_id, *target_field_id),
        _ => return None,
    };
    let target_scope = scope.table(table_id);
    if target_scope.no_rows || target_scope.hidden.contains(&field_id) {
        return None;
    }
    let target = crate::tables::get(meta, table_id).await.ok()?;
    if target.base_id != base_id {
        return None;
    }
    let visible = target_scope.visible_schema(&target.schema());
    own_number_display(visible.get(field_id)?)
}

async fn report_number_formats(
    meta: &PgPool,
    base_id: Uuid,
    schema: &TableSchema,
    scope: &Scope,
    source: &WidgetSource,
) -> Vec<Value> {
    let aggregates = match source {
        WidgetSource::Metric {
            aggregate: MetricAggregate::Formula(_),
            ..
        } => return vec![json!({"format": "formula"})],
        WidgetSource::Metric {
            aggregate: MetricAggregate::Simple(a),
            ..
        } => vec![a],
        WidgetSource::Chart {
            aggregate,
            additional_aggregates,
            ..
        } => std::iter::once(aggregate)
            .chain(additional_aggregates)
            .collect(),
        _ => return vec![],
    };
    let mut formats = Vec::with_capacity(aggregates.len());
    for aggregate in aggregates {
        if matches!(
            aggregate.func,
            AggFn::Count | AggFn::Distinct | AggFn::Empty | AggFn::Checked | AggFn::Unchecked
        ) {
            formats.push(json!({"format":"number","precision":0}));
            continue;
        }
        let Some(field) = schema.get(aggregate.field_id) else {
            formats.push(Value::Null);
            continue;
        };
        let mut display = report_number_display(meta, base_id, schema, scope, field)
            .await
            .unwrap_or(NumberDisplay {
                format: NumberFormat::Number,
                symbol: None,
                max: None,
                precision: None,
            });
        if matches!(aggregate.func, AggFn::Avg | AggFn::Median | AggFn::StdDev) {
            display.precision = Some(display.precision.unwrap_or_default().max(2));
        }
        formats.push(json!(display));
    }
    formats
}

/// 公开报告只带展示文本。按维度批量读取发布范围内的主字段，无法显示时绝不回退到记录 id。
async fn relabel_report_links(
    meta: &PgPool,
    base_id: Uuid,
    ctx: &FilterContext<'_>,
    schema: &TableSchema,
    groups: &[GroupByOrId],
    chart: &mut Value,
) -> Result<(), AppError> {
    for (i, group) in groups.iter().enumerate() {
        let Some((target, _, _)) = schema
            .get(group.0.field_id)
            .and_then(FieldDef::link_options)
        else {
            continue;
        };
        let mut cells = Vec::new();
        if i == 0 && chart.get("series").is_none() {
            cells.extend(chart["points"].as_array_mut().into_iter().flatten());
        } else if i == 0 {
            cells.extend(
                chart["series"]
                    .as_array_mut()
                    .into_iter()
                    .flatten()
                    .flat_map(|series| series["points"].as_array_mut().into_iter().flatten()),
            );
        } else {
            cells.extend(
                chart["series"]
                    .as_array_mut()
                    .into_iter()
                    .flatten()
                    .filter_map(|series| series["dimensions"].get_mut(i - 1)),
            );
        }
        let id_of = |cell: &Value| cell["key"].as_str().and_then(|id| Uuid::parse_str(id).ok());
        let ids: std::collections::BTreeSet<_> =
            cells.iter().filter_map(|cell| id_of(cell)).collect();
        let scope = ctx.scope.table(target);
        let mut labels = std::collections::HashMap::new();
        if !ids.is_empty() && !scope.no_rows {
            match crate::tables::get(meta, target).await {
                Ok(table) if table.base_id == base_id => {
                    let ids = ids.into_iter().collect::<Vec<_>>();
                    labels.extend(
                        crate::links::record_labels(ctx.data, &table.schema(), scope, &ids, ctx.tz)
                            .await?,
                    );
                }
                Err(e) if e.code != mt_core::error::ErrorCode::ResourceNotFound => return Err(e),
                _ => {}
            }
        }
        for cell in cells {
            if !cell["key"].is_null() {
                cell["label"] = json!(
                    id_of(cell)
                        .and_then(|id| labels.get(&id))
                        .map(String::as_str)
                        .filter(|label| !label.trim().is_empty())
                        .unwrap_or("关联记录不可用")
                );
            }
        }
    }
    Ok(())
}

/// 算一个组件的数据。错误原样抛出，由 `data` 收成该项的 error。
/// scope 是权限范围（合同 API-M4 §3）：按 Base 判定，取数时只用可见字段。
async fn widget_data(
    meta: &PgPool,
    dash: &Dashboard,
    w: &Widget,
    ctx: &FilterContext<'_>,
    public_formats: Option<&mut Vec<Value>>,
) -> Result<WidgetData, AppError> {
    let data = ctx.data;
    let default_tz = ctx.tz;

    let src = WidgetSource::parse(w.ty, &w.source)?;
    let table_id = match src.table_id() {
        Some(id) => id,
        None => {
            return Ok(WidgetData::Ok {
                id: w.id,
                data: Value::Null,
                filter: None,
                not_filtered: None,
                grain: None,
            });
        }
    };
    let table: Table = crate::tables::get(meta, table_id).await?;
    if table.base_id != dash.base_id {
        return Err(invalid(
            "source.tableId",
            "组件的数据源必须是同一个数据空间里的表",
        ));
    }
    let scope = ctx.scope.table(table_id);
    let schema = scope.visible_schema(&table.schema());
    src.validate(&schema)?;

    let grain_eligible = matches!(&src, WidgetSource::Chart { group_by, .. }
        if matches!(w.ty, WidgetType::Line | WidgetType::Area)
            && schema.get(group_by.field_id).is_some_and(|f| f.value_type().is_date()))
        || matches!(&src, WidgetSource::Pivot { col_field_id, .. }
            if schema.get(*col_field_id).is_some_and(|f| f.value_type().is_date()));
    let effective =
        dashboard_filters::effective(ctx, w.id, table_id, &table.fields, grain_eligible).await?;
    if let Some(needs_value) = effective.needs_value {
        return Ok(WidgetData::NeedsValue {
            id: w.id,
            needs_value,
        });
    }
    let global = effective.filter.clone();
    let grain = effective.grain;
    let for_report = public_formats.is_some();
    if let Some(formats) = public_formats {
        *formats = report_number_formats(meta, dash.base_id, &schema, ctx.scope, &src).await;
    }
    let value = match src {
        WidgetSource::Metric {
            filter, aggregate, ..
        } => {
            // 公式把用到的汇总项一次算出来，再把值代回表达式；单字段汇总直接取第一列。
            let aggregates = match &aggregate {
                MetricAggregate::Simple(a) => vec![a.clone()],
                MetricAggregate::Formula(f) => f.aggregates().to_vec(),
            };
            let groups = crate::stats::stats_in(
                data,
                &schema,
                &stats_query(
                    dashboard_filters::merge(filter, global.clone()),
                    vec![],
                    aggregates,
                ),
                None,
                default_tz,
                scope,
            )
            .await?;
            let value = match (groups.first(), &aggregate) {
                (Some(g), MetricAggregate::Formula(f)) => {
                    let values: Vec<Option<Value>> = (0..f.aggregates().len())
                        .map(|i| g.values.get(&i.to_string()).cloned().flatten())
                        .collect();
                    f.evaluate(&values, g.count).unwrap_or(Value::Null)
                }
                (g, _) => g.and_then(agg_of).cloned().unwrap_or(Value::Null),
            };
            json!({ "value": value })
        }
        WidgetSource::Chart {
            table_id: _,
            filter,
            group_by,
            series_by,
            aggregate,
            additional_aggregates,
            sort,
            limit,
            from,
            to,
            color_mode: _,
            color: _,
        } => {
            let date_keyed = schema
                .get(group_by.field_id)
                .is_some_and(|f| f.value_type().is_date());
            let dated = matches!(w.ty, WidgetType::Line | WidgetType::Area) && date_keyed;
            let mut group_by = group_by;
            if dated && group_by.granularity.is_none() {
                group_by.granularity = Some(Default::default());
            }
            let (from, to) = if dated && grain.is_some() {
                group_by.granularity = grain;
                (None, None)
            } else {
                (from, to)
            };
            let mut dimensions = vec![group_by.clone()];
            dimensions.extend(series_by.clone());
            let mut query = stats_query(
                dashboard_filters::merge(filter, global.clone()),
                dimensions,
                vec![aggregate],
            );
            query.aggregates.extend(additional_aggregates);
            let mut chart = if !series_by.is_empty() {
                // 按维度一独立汇总，统一分类轴的排序和截断，也供环图内环使用。
                let nested_pie =
                    w.ty == WidgetType::Pie && series_by.len() == 1 && query.aggregates.len() == 1;
                let axis_totals = if nested_pie || !date_keyed {
                    let mut axis_query = query.clone();
                    axis_query.group_by.truncate(1);
                    axis_query.aggregates.truncate(1);
                    let groups =
                        crate::stats::stats_in(data, &schema, &axis_query, None, default_tz, scope)
                            .await?;
                    Some(points_for(
                        &ranked_groups(groups, sort, limit, date_keyed),
                        0,
                    ))
                } else {
                    None
                };
                let axis_order = axis_totals.as_ref().map(|points| {
                    points
                        .iter()
                        .enumerate()
                        .map(|(i, p)| (p.key.clone(), i))
                        .collect()
                });
                let mut result = chart_series(
                    data,
                    &schema,
                    &query,
                    &group_by,
                    scope,
                    ChartSeriesOptions {
                        dated,
                        from: from.as_deref(),
                        to: to.as_deref(),
                        tz: default_tz,
                        axis_order: axis_order.as_ref(),
                    },
                )
                .await?;
                if let Some(points) = axis_totals
                    && (w.ty != WidgetType::Pie || nested_pie)
                {
                    result["axisTotals"] = json!(points);
                }
                result
            } else {
                let groups =
                    crate::stats::stats_in(data, &schema, &query, None, default_tz, scope).await?;
                let groups = ranked_groups(groups, sort, limit, date_keyed);
                let buckets = if dated {
                    chart_buckets(
                        group_by.granularity.unwrap_or_default(),
                        from.as_deref(),
                        to.as_deref(),
                        groups.iter().filter_map(|g| g.key.as_deref()),
                    )?
                } else {
                    Vec::new()
                };
                let project = |index: usize| {
                    let points = points_for(&groups, index);
                    if dated {
                        fill_buckets(
                            &schema,
                            &group_by,
                            points,
                            &buckets,
                            default_tz,
                            query.aggregates[index].func,
                        )
                    } else {
                        Ok(points)
                    }
                };
                if query.aggregates.len() == 1 {
                    json!({ "points": project(0)? })
                } else {
                    let mut series = Vec::new();
                    for index in 0..query.aggregates.len() {
                        series.push(json!({ "dimensions": [], "aggregateIndex": index, "points": project(index)? }));
                    }
                    let mut result =
                        json!({ "points": [], "series": series, "seriesTotal": series.len() });
                    if !date_keyed && w.ty != WidgetType::Pie {
                        result["axisTotals"] = series[0]["points"].clone();
                    }
                    result
                }
            };
            if for_report {
                relabel_report_links(
                    meta,
                    dash.base_id,
                    ctx,
                    &schema,
                    &query.group_by,
                    &mut chart,
                )
                .await?;
            }
            chart
        }
        WidgetSource::Table {
            table_id: _,
            filter,
            field_ids,
            scatter: _,
            scatter_group_field_id,
            sort,
            limit,
        } => {
            let limit = limit.unwrap_or(DEFAULT_TABLE_ROWS).min(MAX_TABLE_ROWS);
            let page = crate::records::search_in(
                data,
                &schema,
                &RecordQuery {
                    filter: Maybe::Set(dashboard_filters::merge(filter, global.clone())),
                    sort: Maybe::Set(Some(sort)),
                    limit: Some(limit),
                    cursor: None,
                    time_zone: None,
                    group_by: GroupByParam::none(),
                },
                None,
                Vec::<SortItem>::new(),
                default_tz,
                scope,
            )
            .await?;
            let mut records = page.records;
            if !field_ids.is_empty() {
                let keep: std::collections::HashSet<String> = field_ids
                    .iter()
                    .chain(scatter_group_field_id.iter())
                    .map(ToString::to_string)
                    .collect();
                for r in &mut records {
                    if let Some(m) = &mut r.derived {
                        m.retain(|k, _| keep.contains(k));
                    }
                    if let Value::Object(m) = &mut r.data {
                        m.retain(|k, _| keep.contains(k));
                    }
                }
            }
            json!({ "records": records, "total": page.total.unwrap_or(records.len() as i64) })
        }
        WidgetSource::Pivot {
            table_id: _,
            filter,
            row_field_id,
            col_field_id,
            col_granularity,
            aggregate,
        } => {
            let col_granularity = if schema
                .get(col_field_id)
                .is_some_and(|f| f.value_type().is_date())
            {
                grain.or(col_granularity)
            } else {
                col_granularity
            };
            let q = StatsQuery {
                aggregates: vec![aggregate],
                group_by: vec![
                    GroupByOrId(GroupBy {
                        order: None,
                        field_id: row_field_id,
                        granularity: None,
                    }),
                    GroupByOrId(GroupBy {
                        order: None,
                        field_id: col_field_id,
                        granularity: col_granularity,
                    }),
                ],
                filter: Maybe::Set(dashboard_filters::merge(filter, global.clone())),
                time_zone: None,
            };
            let pivot: PivotData =
                crate::stats::pivot_in(data, &schema, &q, None, default_tz, scope).await?;
            serde_json::to_value(pivot).map_err(|e| corrupt("透视数据", e))?
        }
        WidgetSource::Text { .. } => Value::Null,
    };
    Ok(WidgetData::Ok {
        id: w.id,
        data: value,
        filter: global,
        not_filtered: effective.not_filtered,
        grain,
    })
}

/// 仪表盘全部组件的数据：单项失败不影响其它项。
pub async fn data(
    meta: &PgPool,
    data: &PgPool,
    dashboard_id: Uuid,
    default_tz: Tz,
) -> Result<Vec<WidgetData>, AppError> {
    data_in(meta, data, dashboard_id, default_tz, &Scope::all()).await
}

/// 带权限范围的仪表盘取数（合同 API-M4 §3）：每个组件只用可见字段；
/// 组件配置引用了不可见字段时该组件回 error，不影响其它组件。
pub async fn data_in(
    meta: &PgPool,
    data: &PgPool,
    dashboard_id: Uuid,
    default_tz: Tz,
    scope: &Scope,
) -> Result<Vec<WidgetData>, AppError> {
    data_with_filters(
        meta,
        data,
        dashboard_id,
        default_tz,
        scope,
        &FilterState::new(),
    )
    .await
}

pub async fn data_with_filters(
    meta: &PgPool,
    data: &PgPool,
    dashboard_id: Uuid,
    default_tz: Tz,
    scope: &Scope,
    state: &FilterState,
) -> Result<Vec<WidgetData>, AppError> {
    let dash = get(meta, dashboard_id).await?;
    let widgets = list_widgets(meta, dashboard_id).await?;
    widget_items(meta, data, &dash, &widgets, default_tz, scope, state).await
}

async fn widget_items(
    meta: &PgPool,
    data: &PgPool,
    dash: &Dashboard,
    widgets: &[Widget],
    tz: Tz,
    scope: &Scope,
    state: &FilterState,
) -> Result<Vec<WidgetData>, AppError> {
    let filters = dashboard_filters::list(meta, dash.id).await?;
    let names = dashboard_filters::select_names(meta, &filters, scope).await?;
    let ctx = FilterContext {
        data,
        filters: &filters,
        state,
        names: &names,
        tz,
        scope,
    };
    for f in filters.iter().filter(|f| f.parent_id.is_some()) {
        if let Some(value) = state
            .get(&f.id)
            .or(f.value.as_ref())
            .filter(|v| !v.is_null())
        {
            let ids = dashboard_filters::cascade_options(meta, &ctx, f).await?;
            if !value["values"].as_array().is_some_and(|values| {
                values
                    .iter()
                    .all(|id| id.as_str().is_some_and(|key| ids.iter().any(|x| x == key)))
            }) {
                return Err(invalid("filters", "子选项不在当前可见范围内"));
            }
        }
    }
    let mut out = Vec::with_capacity(widgets.len());
    for w in widgets {
        let item = match widget_data(meta, dash, w, &ctx, None).await {
            Ok(v) => v,
            Err(e) => WidgetData::Failed {
                id: w.id,
                error: WidgetError {
                    code: e.code.code().to_string(),
                    message: e.message.clone(),
                },
            },
        };
        out.push(item);
    }
    Ok(out)
}

pub async fn snapshot_widgets(
    meta: &PgPool,
    data: &PgPool,
    dashboard_id: Uuid,
    ids: &[Uuid],
    tz: Tz,
    scope: &Scope,
) -> Result<(Dashboard, Vec<Widget>, Vec<WidgetData>), AppError> {
    let dashboard = get(meta, dashboard_id).await?;
    let mut widgets = list_widgets(meta, dashboard_id).await?;
    widgets.retain(|widget| ids.contains(&widget.id));
    if widgets.is_empty() || widgets.len() != ids.len() {
        return Err(invalid("widgetIds", "选择的日报组件已变化，请重新保存订阅"));
    }
    let items = widget_items(
        meta,
        data,
        &dashboard,
        &widgets,
        tz,
        scope,
        &FilterState::new(),
    )
    .await?;
    Ok((dashboard, widgets, items))
}

/// Only explicitly selected components are read. Public links return projected data.
#[derive(Default)]
pub struct ReportOptions<'a> {
    pub pinned: Option<&'a Value>,
    pub public_filters: Option<&'a [Uuid]>,
    pub selections: Option<&'a std::collections::BTreeMap<Uuid, usize>>,
}

pub async fn report(
    meta: &PgPool,
    data: &PgPool,
    id: Uuid,
    ids: &[Uuid],
    tz: Tz,
    scope: &Scope,
    options: ReportOptions<'_>,
) -> Result<(Value, Value), AppError> {
    let ReportOptions {
        pinned,
        public_filters,
        selections,
    } = options;
    let public = public_filters.is_some();
    let dash = get(meta, id).await?;
    let all = list_widgets(meta, id).await?;
    let widgets = ids
        .iter()
        .map(|key| {
            all.iter()
                .find(|w| {
                    w.id == *key
                        && !matches!(w.ty, WidgetType::Text | WidgetType::Pivot)
                        && (public || !matches!(w.ty, WidgetType::Table | WidgetType::Scatter))
                })
                .ok_or_else(|| invalid("fieldIds", "请选择支持的报告组件"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let filters = dashboard_filters::list(meta, id).await?;
    let mut def = json!({"widgets":widgets,"filters":filters});
    if let Some(ids) = public_filters {
        if ids.len() > 8 || ids.iter().collect::<std::collections::HashSet<_>>().len() != ids.len()
        {
            return Err(invalid("filterIds", "最多发布八个不重复的筛选"));
        }
        def["publicFilters"] = json!(ids);
    }
    if pinned.is_some_and(|v| *v != def) {
        return Err(invalid("source", "来源已变更，请重新发布"));
    }
    let names = dashboard_filters::select_names(meta, &filters, scope).await?;
    let defaults = FilterState::new();
    let template = FilterContext {
        data,
        filters: &filters,
        state: &defaults,
        names: &names,
        tz,
        scope,
    };
    let (state, controls) = public_report_filters(
        meta,
        &template,
        public_filters.unwrap_or_default(),
        selections,
    )
    .await?;
    let ctx = FilterContext {
        data,
        filters: &filters,
        state: &state,
        names: &names,
        tz,
        scope,
    };
    let mut cards = vec![];
    for w in widgets {
        let mut rows = vec![];
        let table = if public && matches!(w.ty, WidgetType::Table | WidgetType::Scatter) {
            Some(report_fields(meta, w, scope).await?)
        } else {
            None
        };
        let mut projection = None;
        let mut formats = Vec::new();
        let payload = widget_data(meta, &dash, w, &ctx, public.then_some(&mut formats)).await;
        if let Ok(WidgetData::Ok { data, .. }) = payload {
            if let Some(fields) = &table {
                let records = data["records"].as_array().into_iter().flatten();
                let columns: Vec<_> = fields.iter().map(|field| &field.name).collect();
                let value = |record: &Value, field: &mt_core::field::FieldDef| -> Value {
                    let key = field.id.to_string();
                    match field.ty {
                        mt_core::field::FieldType::CreatedAt => record["createdAt"].clone(),
                        mt_core::field::FieldType::UpdatedAt => record["updatedAt"].clone(),
                        _ if field.ty.is_derived() => record["derived"][key].clone(),
                        _ => record["data"][key].clone(),
                    }
                };
                if w.ty == WidgetType::Scatter {
                    let points: Vec<_> = records
                        .filter_map(|record| {
                            Some([
                                value(record, &fields[0]).as_f64()?,
                                value(record, &fields[1]).as_f64()?,
                            ])
                        })
                        .collect();
                    projection = Some((
                        "scatter",
                        json!({"columns":columns,"points":points,"total":data["total"]}),
                    ));
                } else {
                    let cells: Vec<Vec<_>> = records
                        .map(|record| {
                            fields
                                .iter()
                                .map(|field| {
                                    mt_core::export::cell(field, &value(record, field)).text()
                                })
                                .collect()
                        })
                        .collect();
                    projection = Some((
                        "table",
                        json!({"columns":columns,"cells":cells,"total":data["total"]}),
                    ));
                }
            }
            if let Some(v) = data.get("value") {
                rows.push(json!({"label":"指标","value":v}));
            }
            for series in
                std::iter::once(&data).chain(data["series"].as_array().into_iter().flatten())
            {
                let mut parts = Vec::new();
                if let Some(index) = series["aggregateIndex"].as_u64() {
                    parts.push(format!("指标 {}", index + 1));
                }
                for dim in series["dimensions"].as_array().into_iter().flatten() {
                    parts.push(dim["label"].as_str().unwrap_or("未填写").to_owned());
                }
                for point in series["points"].as_array().into_iter().flatten() {
                    let label = point["label"].as_str().unwrap_or("未分类");
                    let label = parts
                        .iter()
                        .map(String::as_str)
                        .chain([label])
                        .collect::<Vec<_>>()
                        .join(" · ");
                    let mut row = json!({"label":label,"value":point["agg"]});
                    if formats.len() > 1 {
                        row["formatIndex"] = series["aggregateIndex"].clone();
                    }
                    rows.push(row);
                }
            }
        } else if pinned.is_none()
            && !(public && matches!(payload, Ok(WidgetData::NeedsValue { .. })))
        {
            return Err(invalid("fieldIds", "组件不可用，请检查权限和默认筛选"));
        }
        let mut card = json!({"title":w.title,"rows":rows});
        if !formats.is_empty() && !rows.is_empty() {
            card["numberFormats"] = Value::Array(formats);
        }
        if let Some((key, value)) = projection {
            card[key] = value;
        }
        cards.push(card);
    }
    let mut out = json!({"cards":cards});
    if !controls.is_empty() {
        out["controls"] = json!(controls);
    }
    Ok((def, out))
}

async fn public_report_filters(
    meta: &PgPool,
    ctx: &FilterContext<'_>,
    public_ids: &[Uuid],
    selections: Option<&std::collections::BTreeMap<Uuid, usize>>,
) -> Result<(FilterState, Vec<Value>), AppError> {
    use mt_core::dashboard_filter::FilterKind;
    let empty = Default::default();
    let selections = selections.unwrap_or(&empty);
    if selections.keys().any(|id| !public_ids.contains(id)) {
        return Err(invalid("selections", "筛选不在公开范围"));
    }
    let mut pending = public_ids
        .iter()
        .map(|id| {
            ctx.filters
                .iter()
                .find(|f| f.id == *id)
                .filter(|f| {
                    f.parent_id.is_none_or(|id| public_ids.contains(&id))
                        && ctx.filters.iter().all(|child| {
                            child.parent_id != Some(f.id) || public_ids.contains(&child.id)
                        })
                })
                .ok_or_else(|| invalid("filterIds", "级联筛选需一起公开父项和子项"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut state = FilterState::new();
    let mut controls = vec![];
    let mut visited = std::collections::HashSet::new();
    while !pending.is_empty() {
        let index = pending
            .iter()
            .position(|filter| {
                filter
                    .parent_id
                    .is_none_or(|parent| visited.contains(&parent))
            })
            .ok_or_else(|| invalid("filterIds", "级联关系不可用"))?;
        let filter = pending.remove(index);
        visited.insert(filter.id);
        let choices = filter
            .options
            .as_ref()
            .filter(|choices| !choices.is_empty())
            .ok_or_else(|| invalid("filterIds", "公开筛选须设定可选项"))?;
        let available = if filter.parent_id.is_some() {
            let ctx = FilterContext {
                state: &state,
                ..*ctx
            };
            Some(dashboard_filters::cascade_options(meta, &ctx, filter).await?)
        } else {
            None
        };
        let usable = |value: &Value| {
            available.as_ref().is_none_or(|available| {
                value["values"].as_array().is_some_and(|values| {
                    values.iter().all(|id| {
                        id.as_str()
                            .is_some_and(|id| available.iter().any(|item| item == id))
                    })
                })
            })
        };
        let labels = choices
            .iter()
            .map(|choice| {
                let label = if filter.kind == FilterKind::Select {
                    choice["values"]
                        .as_array()
                        .filter(|items| !items.is_empty())
                        .and_then(|ids| {
                            ids.iter()
                                .map(|id| ctx.names.get(&filter.id)?.get(id.as_str()?).cloned())
                                .collect::<Option<Vec<_>>>()
                                .map(|labels| labels.join("、"))
                        })
                        .ok_or_else(|| invalid("filterIds", "公开选项包含无权查看或已移除的值"))?
                } else if filter.kind == FilterKind::TimeGrain {
                    match choice["grain"].as_str() {
                        Some("day") => "按日",
                        Some("week") => "按周",
                        Some("month") => "按月",
                        Some("quarter") => "按季",
                        Some("year") => "按年",
                        _ => "默认粒度",
                    }
                    .to_owned()
                } else {
                    public_date_label(choice)
                };
                Ok(usable(choice).then_some(label))
            })
            .collect::<Result<Vec<_>, AppError>>()?;
        if let Some(&index) = selections.get(&filter.id) {
            let choice = choices
                .get(index)
                .filter(|choice| usable(choice))
                .ok_or_else(|| invalid("selections", "选项不在当前公开范围"))?;
            state.insert(filter.id, choice.clone());
        } else if filter
            .value
            .as_ref()
            .is_some_and(|value| !value.is_null() && !usable(value))
        {
            state.insert(filter.id, Value::Null);
        }
        controls.push(
            json!({"id":filter.id,"parentId":filter.parent_id,"label":filter.label,
            "options":labels,"selected":selections.get(&filter.id)}),
        );
    }
    Ok((state, controls))
}

fn public_date_label(value: &Value) -> String {
    if let (Some(from), Some(to)) = (value["from"].as_str(), value["to"].as_str()) {
        return format!("{from} 至 {to}");
    }
    if let Some(preset) = value["preset"].as_str() {
        return match preset {
            "today" => "今天",
            "yesterday" => "昨天",
            "tomorrow" => "明天",
            "this_week" => "本周",
            "last_week" => "上周",
            "next_week" => "下周",
            "this_month" => "本月",
            "last_month" => "上月",
            "next_month" => "下月",
            "this_year" => "今年",
            "last_year" => "去年",
            "next_year" => "明年",
            _ => "预设日期",
        }
        .to_owned();
    }
    let unit = match value["unit"].as_str() {
        Some("day") => "天",
        Some("week" | "weekCalendar") => "周",
        Some("month" | "monthCalendar") => "个月",
        Some("quarter") => "季",
        Some("year") => "年",
        _ => "期",
    };
    let prefix = match value["direction"].as_str() {
        Some("last") => "最近",
        Some("next") => "未来",
        _ => "本",
    };
    format!("{prefix} {} {unit}", value["count"].as_u64().unwrap_or(1))
}

async fn report_fields(
    meta: &PgPool,
    widget: &Widget,
    scope: &Scope,
) -> Result<Vec<mt_core::field::FieldDef>, AppError> {
    let WidgetSource::Table {
        table_id,
        field_ids,
        ..
    } = WidgetSource::parse(widget.ty, &widget.source)?
    else {
        return Err(invalid("fieldIds", "组件没有公开字段"));
    };
    if field_ids.is_empty() || field_ids.len() > mt_core::share::MAX_PUBLIC_COLUMNS {
        return Err(invalid("fieldIds", "须在表格组件中明确选择要公开的列"));
    }
    let schema = crate::tables::load_schema(meta, table_id).await?;
    let visible = scope.table(table_id).visible_schema(&schema);
    field_ids
        .iter()
        .map(|id| {
            visible
                .get(*id)
                .filter(|field| {
                    mt_core::share::column_publishable(field.ty)
                        || (widget.ty == WidgetType::Scatter && AggFn::Sum.applies_to_field(field))
                })
                .cloned()
                .ok_or_else(|| invalid("fieldIds", "组件包含不可公开或已隐藏的列"))
        })
        .collect()
}
