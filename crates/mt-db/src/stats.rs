//! 汇总查询（data 池）：列底汇总、分组标题、看板列底、仪表盘组件共用。
//!
//! 一次查询算出「组键 + 组内记录数 + 各聚合」。选项类分组即使没有记录也要出现（看板的空列、
//! 图表的零柱），所以结果不是 SQL 的原样，而是按字段定义补齐、排好序的：
//! 选项按选项顺序、复选框先已勾选、其余按值升序、空值组永远最后。

use chrono_tz::Tz;
use mt_core::dashboard::{GroupStat, PivotData, PivotTotals};
use mt_core::error::AppError;
use mt_core::field::{FieldDef, invalid};
use mt_core::query::{FilterGroup, Maybe, Param, QueryCtx, SelectSql};
use mt_core::record::TableSchema;
use mt_core::scope::Scope;
use mt_core::stats::{
    Aggregate, Granularity, GroupBy, KeyKind, MAX_AGGREGATES, StatsQuery, compile_stats,
    drill_filter, group_key_sql, group_value, parse_agg, validate_aggregate, validate_group_by,
};
use serde_json::Value;
use sqlx::postgres::{PgArguments, PgPool};
use sqlx::{Postgres, Row};
use std::collections::BTreeMap;

use crate::error::db_error;

/// SQL 返回的一行：各层键的文本、计数、各聚合的值。
#[derive(Debug, Clone)]
struct StatRow {
    keys: Vec<Option<String>>,
    count: i64,
    values: Vec<Option<Value>>,
}

/// 一个分组键与它的字段：补空组、起标签、下钻都要用到字段定义。
#[derive(Debug, Clone)]
struct KeyDef {
    field: FieldDef,
    granularity: Option<Granularity>,
    kind: KeyKind,
}

fn values_map(values: &[Option<Value>]) -> BTreeMap<String, Option<Value>> {
    values
        .iter()
        .enumerate()
        .map(|(i, v)| (i.to_string(), v.clone()))
        .collect()
}

/// 空组的各聚合：计数、求和是 0，其余（平均 / 最值 / 中位数 / 标准差 / 极差 / 最早最晚）没有定义是 null。
fn empty_values(aggregates: &[Aggregate]) -> Vec<Option<Value>> {
    aggregates
        .iter()
        .map(|a| a.func.empty_is_zero().then(|| Value::from(0)))
        .collect()
}

fn bind<'q>(
    sel: sqlx::query::Query<'q, Postgres, PgArguments>,
    p: &'q Param,
) -> sqlx::query::Query<'q, Postgres, PgArguments> {
    match p {
        Param::Text(s) => sel.bind(s.as_str()),
        Param::TextArr(v) => sel.bind(v.as_slice()),
        Param::Bool(b) => sel.bind(*b),
    }
}

/// 跑一条组键 + 聚合的查询，返回字段定义与原始行（SQL 的顺序）。
async fn run(
    data: &PgPool,
    schema: &TableSchema,
    groups: &[GroupBy],
    aggregates: &[Aggregate],
    filter: Option<&FilterGroup>,
    ctx: &QueryCtx,
    // true = 权限范围是「一行都看不见」：分组键照常算（空组也要出现），只是不查库
    none: bool,
) -> Result<(Vec<KeyDef>, Vec<StatRow>), AppError> {
    // 公式在读路径求值，统计 SQL 按声明的结果类型处理这些值。
    let sql_schema = schema.query_schema();
    if aggregates.len() > MAX_AGGREGATES {
        return Err(invalid(
            "aggregates",
            format!("最多 {MAX_AGGREGATES} 个汇总项"),
        ));
    }
    for a in aggregates {
        validate_aggregate(&sql_schema, a, "aggregates")?;
    }
    // 时区参数先绑（$1），表 id 之后：compile_stats 要求与它共用同一个参数列表
    let mut q = SelectSql::default();
    let mut gks = Vec::with_capacity(groups.len());
    let mut defs = Vec::with_capacity(groups.len());
    for g in groups {
        let f = validate_group_by(&sql_schema, g)?;
        let gk = group_key_sql(f, g.granularity, ctx.tz, &mut q);
        defs.push(KeyDef {
            field: schema.get(g.field_id).expect("已校验字段").clone(),
            granularity: g.granularity,
            kind: gk.kind,
        });
        gks.push(gk);
    }
    if none {
        return Ok((defs, Vec::new()));
    }
    let mut c = compile_stats(&sql_schema, &gks, aggregates, filter, ctx, q)?;
    // 汇总字段在读取时计算。只为本次统计使用的派生字段读取记录，
    // 再通过只读 CTE 将派生值提供给同一套分组和汇总 SQL。
    let mut derived: std::collections::HashSet<_> = groups
        .iter()
        .map(|g| g.field_id)
        .chain(aggregates.iter().map(|a| a.field_id))
        .filter(|id| schema.get(*id).is_some_and(|f| f.ty.is_derived()))
        .collect();
    derived.extend(crate::records::filter_formulas(schema, filter));
    if !derived.is_empty() {
        let materialized = crate::records::materialize(data, schema, filter, &derived, ctx).await?;
        c.params.push(Param::Text(
            serde_json::to_string(&materialized).unwrap_or_default(),
        ));
        let p = c.params.len();
        c.sql = format!(
            "WITH stats_records AS (SELECT r.id, r.table_id, r.deleted_at, r.created_at, r.updated_at, r.created_by, r.updated_by, \
            r.data || COALESCE(d.vals, '{{}}'::jsonb) AS data FROM mt_data.record r \
            JOIN jsonb_to_recordset(${p}::text::jsonb) AS d(id uuid, vals jsonb) ON d.id = r.id) {}",
            c.sql
                .replacen("FROM mt_data.record r", "FROM stats_records r", 1)
        );
    }
    let mut sel = sqlx::query(&c.sql);
    for p in &c.params {
        sel = bind(sel, p);
    }
    let rows = sel.fetch_all(data).await.map_err(db_error)?;
    let n = groups.len();
    let out = rows
        .iter()
        .map(|row| {
            let keys = (0..n)
                .map(|i| row.try_get::<Option<String>, _>(i))
                .collect::<Result<Vec<_>, _>>()
                .map_err(db_error)?;
            let count: Option<String> = row.try_get(n).map_err(db_error)?;
            let values = (0..aggregates.len())
                .map(|i| {
                    let s: Option<String> = row.try_get(n + 1 + i)?;
                    Ok(s.as_deref()
                        .and_then(|s| parse_agg(aggregates[i].func, Some(s))))
                })
                .collect::<Result<Vec<_>, sqlx::Error>>()
                .map_err(db_error)?;
            Ok(StatRow {
                keys,
                count: count.and_then(|c| c.parse().ok()).unwrap_or(0),
                values,
            })
        })
        .collect::<Result<Vec<_>, AppError>>()?;
    Ok((defs, out))
}

fn drill(
    d: &KeyDef,
    key: Option<&str>,
    tz: Tz,
) -> Result<Option<mt_core::query::FilterRule>, AppError> {
    // 派生值不在记录的 data 中，现有记录筛选接口无法表达该组。
    if d.field.ty == mt_core::field::FieldType::Formula {
        let mut f = d.field.clone();
        f.ty = f.value_type();
        return drill_filter(&f, d.kind, d.granularity, key, tz).map(Some);
    }
    if d.field.ty.is_derived() {
        return Ok(None);
    }
    drill_filter(&d.field, d.kind, d.granularity, key, tz).map(Some)
}

/// 一层分组的组（带补齐与排序）。rows 是 SQL 原样顺序。
#[allow(clippy::too_many_arguments)]
fn one_level(
    d: &KeyDef,
    rows: Vec<StatRow>,
    depth: usize,
    aggregates: &[Aggregate],
    tz: Tz,
) -> Result<Vec<GroupStat>, AppError> {
    let key_of = |r: &StatRow| r.keys.get(depth).cloned().flatten();
    let mut rest: Vec<StatRow> = rows;
    let mut out: Vec<GroupStat> = Vec::new();
    let push = |r: StatRow,
                key: Option<String>,
                label: Option<String>,
                color: Option<String>|
     -> Result<GroupStat, AppError> {
        Ok(GroupStat {
            filter: drill(d, key.as_deref(), tz)?,
            value: group_value(d.kind, key.as_deref()),
            key,
            label,
            color,
            count: r.count,
            values: values_map(&r.values),
        })
    };
    match d.kind {
        KeyKind::Choice => {
            // 选项顺序；没有记录的选项也出现（count 0）
            for c in d.field.choices() {
                let hit = rest
                    .iter()
                    .position(|r| key_of(r).as_deref() == Some(c.id.as_str()));
                let r = hit.map(|i| rest.remove(i)).unwrap_or(StatRow {
                    keys: vec![],
                    count: 0,
                    values: empty_values(aggregates),
                });
                out.push(push(
                    r,
                    Some(c.id.clone()),
                    Some(c.name.clone()),
                    c.color.clone(),
                )?);
            }
            // 记录里留着已删选项的值：排在已知选项之后
            let orphans: Vec<usize> = rest
                .iter()
                .enumerate()
                .filter(|(_, r)| key_of(r).is_some())
                .map(|(i, _)| i)
                .collect();
            for i in orphans.into_iter().rev() {
                let r = rest.remove(i);
                let label = key_of(&r);
                out.push(push(r, label.clone(), label, None)?);
            }
        }
        KeyKind::Checkbox => {
            for (k, label) in [("true", "已勾选"), ("false", "未勾选")] {
                let hit = rest.iter().position(|r| key_of(r).as_deref() == Some(k));
                let r = hit.map(|i| rest.remove(i)).unwrap_or(StatRow {
                    keys: vec![],
                    count: 0,
                    values: empty_values(aggregates),
                });
                out.push(push(r, Some(k.to_string()), Some(label.to_string()), None)?);
            }
        }
        KeyKind::Text | KeyKind::Number => {
            // SQL 已按值升序、空值最后排好
            for r in rest.drain(..) {
                let label = key_of(&r);
                out.push(push(r, label.clone(), label, None)?);
            }
        }
    }
    // 空值组永远最后
    if let Some(i) = rest.iter().position(|r| key_of(r).is_none()) {
        let r = rest.remove(i);
        out.push(push(r, None, None, None)?);
    }
    Ok(out)
}

/// 汇总接口（合同 §2.2）：最多一层分组。请求没带 filter 时用视图保存的筛选。
pub async fn stats(
    data: &PgPool,
    schema: &TableSchema,
    q: &StatsQuery,
    view_filter: Option<FilterGroup>,
    default_tz: Tz,
) -> Result<Vec<GroupStat>, AppError> {
    stats_in(data, schema, q, view_filter, default_tz, &Scope::all()).await
}

/// 带权限范围的汇总（合同 API-M4 §3）：只用可见字段；行级条件并入筛选；
/// 「一行都看不见」时按没有记录出各组（分组键照常补齐）。
pub async fn stats_in(
    data: &PgPool,
    schema: &TableSchema,
    q: &StatsQuery,
    view_filter: Option<FilterGroup>,
    default_tz: Tz,
    scope: &Scope,
) -> Result<Vec<GroupStat>, AppError> {
    let visible = scope.visible_schema(schema);
    let schema = &visible;
    let ctx = q.ctx(default_tz)?;
    if q.group_by.len() > 1 {
        return Err(invalid("groupBy", "目前只支持一层分组"));
    }
    let base_filter: Option<&FilterGroup> = match &q.filter {
        Maybe::Skip => view_filter.as_ref(),
        Maybe::Set(f) => f.as_ref(),
    };
    let merged = scope.resolved_filter(schema, base_filter)?;
    let filter: Option<&FilterGroup> = merged.as_ref();
    let groups: Vec<GroupBy> = q.group_by.iter().map(|g| g.0.clone()).collect();
    let (defs, rows) = run(
        data,
        schema,
        &groups,
        &q.aggregates,
        filter,
        &ctx,
        scope.no_rows,
    )
    .await?;
    match defs.first() {
        None => {
            // 不分组：恰好一组
            let r = rows.into_iter().next().unwrap_or(StatRow {
                keys: vec![],
                count: 0,
                values: empty_values(&q.aggregates),
            });
            Ok(vec![GroupStat {
                key: None,
                value: Value::Null,
                label: None,
                color: None,
                count: r.count,
                filter: None,
                values: values_map(&r.values),
            }])
        }
        Some(d) => {
            let mut out = one_level(d, rows, 0, &q.aggregates, ctx.tz)?;
            use mt_core::stats::GroupOrder;
            match groups[0].order {
                Some(GroupOrder::CountAsc) => out.sort_by_key(|g| g.count),
                Some(GroupOrder::CountDesc) => out.sort_by_key(|g| std::cmp::Reverse(g.count)),
                _ => {}
            }
            Ok(out)
        }
    }
}

/// 图表的多维分组，每个结果保留各维度和该组合的记录数。
pub struct ChartGroup {
    pub dimensions: Vec<GroupStat>,
    pub count: i64,
    pub values: Vec<Option<Value>>,
}

pub async fn chart_groups_in(
    data: &PgPool,
    schema: &TableSchema,
    q: &StatsQuery,
    default_tz: Tz,
    scope: &Scope,
) -> Result<Vec<ChartGroup>, AppError> {
    if !(1..=3).contains(&q.group_by.len()) || !(1..=4).contains(&q.aggregates.len()) {
        return Err(invalid(
            "groupBy",
            "图表需要 1 至 3 个分组字段和 1 至 4 个汇总项",
        ));
    }
    let visible = scope.visible_schema(schema);
    let ctx = q.ctx(default_tz)?;
    let filter = match &q.filter {
        Maybe::Skip => None,
        Maybe::Set(f) => f.as_ref(),
    };
    let merged = scope.resolved_filter(schema, filter)?;
    let groups: Vec<_> = q.group_by.iter().map(|g| g.0.clone()).collect();
    let (defs, rows) = run(
        data,
        &visible,
        &groups,
        &q.aggregates,
        merged.as_ref(),
        &ctx,
        scope.no_rows,
    )
    .await?;
    let mut labels = Vec::new();
    for (i, def) in defs.iter().enumerate() {
        let mut counts = BTreeMap::<Option<String>, i64>::new();
        for row in &rows {
            *counts.entry(row.keys[i].clone()).or_default() += row.count;
        }
        let projected = counts
            .into_iter()
            .map(|(key, count)| StatRow {
                keys: vec![key],
                count,
                values: vec![],
            })
            .collect();
        labels.push(
            one_level(def, projected, 0, &[], ctx.tz)?
                .into_iter()
                .map(|g| (g.key.clone(), g))
                .collect::<BTreeMap<_, _>>(),
        );
    }
    Ok(rows
        .into_iter()
        .map(|row| ChartGroup {
            dimensions: row
                .keys
                .iter()
                .enumerate()
                .filter_map(|(i, key)| labels[i].get(key).cloned())
                .collect(),
            count: row.count,
            values: row.values,
        })
        .collect())
}

/// 透视：行 × 列两层分组（合同 §3.3 pivot）。q.group_by 必须恰好两项：[行字段, 列字段]。
///
/// 缺的格子按「空组」的规则补：求和是 0，其余是 null。
pub async fn pivot(
    data: &PgPool,
    schema: &TableSchema,
    q: &StatsQuery,
    view_filter: Option<FilterGroup>,
    default_tz: Tz,
) -> Result<PivotData, AppError> {
    pivot_in(data, schema, q, view_filter, default_tz, &Scope::all()).await
}

/// 带权限范围的透视，规则同 [stats_in]。
pub async fn pivot_in(
    data: &PgPool,
    schema: &TableSchema,
    q: &StatsQuery,
    view_filter: Option<FilterGroup>,
    default_tz: Tz,
    scope: &Scope,
) -> Result<PivotData, AppError> {
    let visible = scope.visible_schema(schema);
    let schema = &visible;
    let ctx = q.ctx(default_tz)?;
    if q.group_by.len() != 2 {
        return Err(invalid("groupBy", "透视需要行、列各一个分组字段"));
    }
    if q.aggregates.len() != 1 {
        return Err(invalid("aggregates", "透视只对一个字段汇总"));
    }
    let base_filter: Option<&FilterGroup> = match &q.filter {
        Maybe::Skip => view_filter.as_ref(),
        Maybe::Set(f) => f.as_ref(),
    };
    let merged = scope.resolved_filter(schema, base_filter)?;
    let filter: Option<&FilterGroup> = merged.as_ref();
    let groups: Vec<GroupBy> = q.group_by.iter().map(|g| g.0.clone()).collect();
    let (defs, rows) = run(
        data,
        schema,
        &groups,
        &q.aggregates,
        filter,
        &ctx,
        scope.no_rows,
    )
    .await?;
    let (rd, cd) = (&defs[0], &defs[1]);

    // 列：每个列键的出现次数与合计先按行累加，再走与一层分组相同的补齐与排序
    let mut col_rows: Vec<StatRow> = Vec::new();
    for r in &rows {
        let k = r.keys[1].clone();
        match col_rows.iter_mut().find(|c| c.keys[0] == k) {
            Some(c) => c.count += r.count,
            None => col_rows.push(StatRow {
                keys: vec![k],
                count: r.count,
                values: empty_values(&q.aggregates),
            }),
        }
    }
    // SQL 先按行再按列排序，日期列首次出现的顺序不一定是日期顺序。
    if cd.field.value_type().is_date() {
        col_rows.sort_by(|a, b| {
            let (a, b) = (&a.keys[0], &b.keys[0]);
            (a.is_none(), a).cmp(&(b.is_none(), b))
        });
    }
    let mut columns = one_level(cd, col_rows, 0, &[], ctx.tz)?;
    // 列的 values 在格子里，列本身没有合计；filter 留着给下钻用（行 AND 列）
    for c in &mut columns {
        c.values = BTreeMap::new();
    }

    // 行：同样的办法得到行的顺序，再把每个格子的值填回去
    let mut row_rows: Vec<StatRow> = Vec::new();
    for r in &rows {
        let k = r.keys[0].clone();
        match row_rows.iter_mut().find(|x| x.keys[0] == k) {
            Some(x) => x.count += r.count,
            None => row_rows.push(StatRow {
                keys: vec![k],
                count: r.count,
                values: empty_values(&q.aggregates),
            }),
        }
    }
    let mut out = one_level(rd, row_rows, 0, &[], ctx.tz)?;
    let empty = empty_values(&q.aggregates);
    for row in &mut out {
        row.values = columns
            .iter()
            .map(|c| (c.key.clone().unwrap_or_default(), empty[0].clone()))
            .collect();
    }
    for r in &rows {
        let (k0, k1) = (r.keys[0].clone(), r.keys[1].clone().unwrap_or_default());
        if let Some(row) = out.iter_mut().find(|x| x.key == k0) {
            row.values.insert(k1, r.values[0].clone());
        }
    }
    // 空值列在 values 里的键是空串（文本列的空串会变成 null，所以不会撞）
    // 合计按明细重算：行合计只按行字段分组、列合计只按列字段分组、总计不分组，
    // 不对格子的值再聚合（各组中位数再平均不是总体中位数）；没有可见记录时不给合计。
    let totals = if scope.no_rows {
        None
    } else {
        let row_tot = run(
            data,
            schema,
            &groups[..1],
            &q.aggregates,
            filter,
            &ctx,
            scope.no_rows,
        )
        .await?;
        let col_tot = run(
            data,
            schema,
            &groups[1..],
            &q.aggregates,
            filter,
            &ctx,
            scope.no_rows,
        )
        .await?;
        let grand = run(
            data,
            schema,
            &[],
            &q.aggregates,
            filter,
            &ctx,
            scope.no_rows,
        )
        .await?;
        let pick = |rs: &[StatRow], key: &Option<String>| {
            rs.iter()
                .find(|r| r.keys.first() == Some(key))
                .and_then(|r| r.values[0].clone())
        };
        let totals = PivotTotals {
            row: out.iter().map(|r| pick(&row_tot.1, &r.key)).collect(),
            col: columns.iter().map(|c| pick(&col_tot.1, &c.key)).collect(),
            grand: grand.1.first().and_then(|r| r.values[0].clone()),
        };
        Some(totals)
    };
    Ok(PivotData {
        columns,
        rows: out,
        totals,
    })
}
