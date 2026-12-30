//! 记录读写（data 池）：一行一 JSONB（技术方案 D1），全部表共用 `mt_data.record`。
//!
//! 读：查询编译器（mt-core::query）产出筛选、排序、游标三段 SQL，在这里拼成一条参数化查询。
//! 写：带乐观锁——带了 expectedVersion 就校验，不符给 WRITE_CONFLICT 并把「别人改成什么样」一并返回，
//! 前端不用再发一次请求就能展示差异。
//!
//! 游标分页不是 OFFSET：每页多取一行来判断「还有没有下一页」，total 只在首页用 COUNT(*) OVER() 顺带算出。

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use mt_core::error::{AppError, ErrorCode};
use mt_core::field::invalid;
use mt_core::history::ActorKind;
use mt_core::new_id;
use mt_core::query::{
    Conj, FilterGroup, FilterNode, KeyExpr, MAX_SORT_KEYS, Maybe, Param, QueryCtx, RecordQuery,
    SelectSql, SortItem, ValueKind, compile_cursor, compile_filter, compile_grouped_cursor,
    decode_cursor, encode_cursor, grouped_fingerprint, next_cursor, order_sql, sort_key_exprs,
    value_from_sql_text,
};
use mt_core::record::{
    BulkDelete, BulkRequest, BulkResult, BulkUpdate, Record, TableSchema, decode_record,
    normalize_write,
};
use mt_core::scope::Scope;
use mt_core::stats::{KeyKind, group_key_expr, group_key_sql, validate_group_by};
use mt_core::time;
use serde_json::{Map, Value};
use sqlx::postgres::PgPool;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::capture::{WriteCtx, set_write_context};
use crate::error::{db_error, not_found};

/// 一页记录。total 只在首页有。
#[derive(Debug, Clone)]
pub struct Page {
    pub order_version: i64,
    pub records: Vec<Record>,
    pub limit: i64,
    pub next_cursor: Option<String>,
    pub total: Option<i64>,
    /// 分组查询时与 records 等长的组键；不分组没有这一列。
    pub groups: Option<Vec<Option<String>>>,
}

/// `mt_data.record` 的一行。total 是查询顺带算出来的窗口列，不查它时为空。
#[derive(Debug, sqlx::FromRow)]
pub struct RowDb {
    pub id: Uuid,
    pub table_id: Uuid,
    pub version: i32,
    pub data: Value,
    pub position: i64,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_by: Option<Uuid>,
    pub updated_at: DateTime<Utc>,
    #[sqlx(default)]
    pub total: Option<i64>,
    /// 分组查询顺带选出的组键文本；不分组时为空。
    #[sqlx(default)]
    pub group_raw: Option<String>,
    /// 组键按排序口径算出来的值（选项序号 / 布尔 / 数字）：游标要用它
    #[sqlx(default)]
    pub group_key: Option<String>,
    #[sqlx(default)]
    pub group_count: Option<i64>,
}

const COLS: &str = "r.id, r.table_id, r.version, r.data, r.position, r.created_by, r.created_at, r.updated_by, r.updated_at";
const LIVE_SQL: &str = "SELECT id, table_id, version, data, position, created_by, created_at, \
     updated_by, updated_at FROM mt_data.record WHERE id = $1 AND deleted_at IS NULL";

// ───────────── 读 ─────────────

/// 按视图（或请求覆盖后的）筛选、排序取一页。
///
/// filter / sort 的取值规则（合同 §2.5）：请求里**没传**就用视图保存的，传了（哪怕是空的）以请求为准。
///
/// 分组（合同 §2.2 `groupBy`）：组键排在排序键最前面，响应里多一份与 records 等长的 `groups`。
/// 多选字段用 LATERAL 展开，一条记录在它所属的每个组各出现一次；这时 total 数的是**记录数**。
#[allow(clippy::too_many_arguments)]
pub async fn search(
    data: &PgPool,
    schema: &TableSchema,
    query: &RecordQuery,
    view_filter: Option<FilterGroup>,
    view_sort: Vec<SortItem>,
    default_tz: Tz,
) -> Result<Page, AppError> {
    search_at(
        data,
        schema,
        query,
        view_filter,
        view_sort,
        default_tz,
        time::now_ms(),
    )
    .await
}

/// 同 [search]，但「现在」由调用方给：统计这类已经取过 now 的路径用它，
/// 派生字段里的 TODAY() 与自己编译的相对日期筛选才共用同一个 today。
pub async fn search_at(
    data: &PgPool,
    schema: &TableSchema,
    query: &RecordQuery,
    view_filter: Option<FilterGroup>,
    view_sort: Vec<SortItem>,
    default_tz: Tz,
    now: DateTime<Utc>,
) -> Result<Page, AppError> {
    search_in_at(
        data,
        schema,
        query,
        view_filter,
        view_sort,
        default_tz,
        &Scope::all(),
        now,
    )
    .await
}

/// 带权限范围的查记录（合同 API-M4 §3）：只用可见字段编译查询（引用不可见字段 = 字段不存在），
/// 行级条件并入筛选，[Scope::no_rows] 时一行都不返回。结果里没有不可见字段。
#[allow(clippy::too_many_arguments)]
pub async fn search_in(
    data: &PgPool,
    schema: &TableSchema,
    query: &RecordQuery,
    view_filter: Option<FilterGroup>,
    view_sort: Vec<SortItem>,
    default_tz: Tz,
    scope: &Scope,
) -> Result<Page, AppError> {
    search_in_at(
        data,
        schema,
        query,
        view_filter,
        view_sort,
        default_tz,
        scope,
        time::now_ms(),
    )
    .await
}

/// 找到任意层级筛选里用到的公式。
pub(crate) fn filter_formulas(schema: &TableSchema, group: Option<&FilterGroup>) -> HashSet<Uuid> {
    fn visit(schema: &TableSchema, group: &FilterGroup, ids: &mut HashSet<Uuid>) {
        for node in &group.children {
            match node {
                FilterNode::Group(g) => visit(schema, g, ids),
                FilterNode::Rule(r) => {
                    if let Some(f) = schema.get_str(&r.field_id)
                        && f.ty == mt_core::field::FieldType::Formula
                    {
                        ids.insert(f.id);
                    }
                }
            }
        }
    }
    let mut ids = HashSet::new();
    if let Some(g) = group {
        visit(schema, g, &mut ids);
    }
    ids
}

/// 只下推满足整个筛选所必需的普通字段条件。OR 中有一支待计算就保留完整的 OR 给最终查询。
fn scan_filter(schema: &TableSchema, group: &FilterGroup) -> Option<FilterGroup> {
    let mut children = Vec::new();
    for node in &group.children {
        let ordinary = match node {
            FilterNode::Rule(r) => schema
                .get_str(&r.field_id)
                .filter(|f| !f.ty.is_derived())
                .map(|_| node.clone()),
            FilterNode::Group(g) => scan_filter(schema, g).map(FilterNode::Group),
        };
        if let Some(node) = ordinary {
            children.push(node);
        } else if group.conj == Conj::Or {
            return None;
        }
    }
    (!children.is_empty()).then_some(FilterGroup {
        conj: group.conj,
        children,
    })
}

/// 网格、日历和统计共用一遍候选扫描，避免统计逐页再发起全表公式查询。
pub(crate) async fn materialize(
    data: &PgPool,
    schema: &TableSchema,
    filter: Option<&FilterGroup>,
    ids: &HashSet<Uuid>,
    ctx: &QueryCtx,
) -> Result<Vec<Value>, AppError> {
    // 只计算需要的派生字段及其传递依赖。保留普通字段供条件模板和关联取值。
    let mut needed = ids.clone();
    let mut todo: Vec<_> = needed.iter().copied().collect();
    while let Some(id) = todo.pop() {
        if let Some(field) = schema.get(id)
            && field.ty == mt_core::field::FieldType::Formula
        {
            for dep in mt_core::formula::dependencies(field).unwrap_or_default() {
                if needed.insert(dep) {
                    todo.push(dep);
                }
            }
        }
    }
    let read = TableSchema::new(
        schema.table_id,
        schema
            .fields
            .iter()
            .filter(|f| !f.ty.is_derived() || needed.contains(&f.id))
            .cloned()
            .collect(),
    );
    let outputs: Vec<_> = read
        .fields
        .iter()
        .filter(|f| ids.contains(&f.id))
        .map(|f| (f.id.to_string(), f.key.clone()))
        .collect();
    let mut sel = SelectSql::default();
    let table = sel.bind(Param::Text(schema.table_id.to_string()));
    let mut clause = format!("r.table_id = {table}::uuid AND r.deleted_at IS NULL");
    if let Some(f) = filter.and_then(|f| scan_filter(schema, f)) {
        clause.push_str(" AND ");
        compile_filter(schema, &f, ctx, &mut sel, &mut clause)?;
    }
    let mut out = vec![];
    let mut last = None;
    loop {
        let seek = last.map_or_else(String::new, |_| {
            format!(" AND r.id > ${}", sel.params.len() + 1)
        });
        let sql = format!(
            "SELECT {COLS} FROM mt_data.record r WHERE {clause}{seek} ORDER BY r.id LIMIT 1000"
        );
        let mut sql_query = sqlx::query_as::<_, RowDb>(&sql);
        for param in &sel.params {
            sql_query = bind_param(sql_query, param);
        }
        if let Some(id) = last {
            sql_query = sql_query.bind(id);
        }
        let rows = sql_query.fetch_all(data).await.map_err(db_error)?;
        let mut records = rows
            .iter()
            .map(|r| decode_row(&read, r))
            .collect::<Result<Vec<_>, _>>()?;
        crate::rollup::attach(data, &read, &mut records, ctx.tz, ctx.now).await?;
        for record in records {
            let mut vals = Map::new();
            if let Some(mut derived) = record.derived {
                for (id, key) in &outputs {
                    if let Some(val) = derived.remove(id) {
                        vals.insert(key.clone(), val);
                    }
                }
            }
            out.push(serde_json::json!({"id": record.id, "vals": vals}));
        }
        if rows.len() < 1000 {
            break;
        }
        last = rows.last().map(|r| r.id);
    }
    Ok(out)
}

pub(crate) fn query_source(
    q: &mut SelectSql,
    table_param: &str,
    formulas: Option<&[Value]>,
) -> Result<String, AppError> {
    let Some(values) = formulas else {
        return Ok("mt_data.record r".into());
    };
    let p = q.bind(Param::Text(
        serde_json::to_string(values).map_err(|_| invalid("formula", "公式结果无法编码"))?,
    ));
    Ok(format!(
        "(SELECT s.id, s.table_id, s.version, s.position, s.created_by, s.created_at, s.updated_by, s.updated_at, s.deleted_at, \
        s.data || d.vals AS data FROM mt_data.record s \
        JOIN jsonb_to_recordset({p}::text::jsonb) AS d(id uuid, vals jsonb) ON d.id = s.id \
        WHERE s.table_id = {table_param}::uuid) r"
    ))
}

/// [search_in] 的本体：「现在」只取一次，物化公式的各页、最终查询的筛选和公式里的 TODAY() 都用它，
/// 跨过午夜时不会前后页算法不一样。
#[allow(clippy::too_many_arguments)]
async fn search_in_at(
    data: &PgPool,
    schema: &TableSchema,
    query: &RecordQuery,
    view_filter: Option<FilterGroup>,
    view_sort: Vec<SortItem>,
    default_tz: Tz,
    scope: &Scope,
    now: DateTime<Utc>,
) -> Result<Page, AppError> {
    let visible = scope.visible_schema(schema);
    let filter = match &query.filter {
        Maybe::Skip => view_filter.as_ref(),
        Maybe::Set(f) => f.as_ref(),
    };
    let merged = scope.resolved_filter(schema, filter)?;
    let sort = match &query.sort {
        Maybe::Skip => view_sort.as_slice(),
        Maybe::Set(s) => s.as_deref().unwrap_or(&[]),
    };
    let mut ids = filter_formulas(&visible, merged.as_ref());
    for field in sort
        .iter()
        .filter_map(|s| visible.get_str(&s.field_id))
        .chain(
            query
                .group_by
                .as_ref()
                .and_then(|g| visible.get(g.field_id)),
        )
    {
        if field.ty == mt_core::field::FieldType::Formula {
            ids.insert(field.id);
        }
    }
    let ctx = QueryCtx {
        now,
        tz: query.tz(default_tz)?,
    };
    let values = if ids.is_empty() {
        None
    } else if scope.no_rows {
        // 仍按公式结果类型校验查询，无需扫描候选记录。
        Some(Vec::new())
    } else {
        Some(materialize(data, &visible, merged.as_ref(), &ids, &ctx).await?)
    };
    search_impl(
        data,
        schema,
        query,
        view_filter,
        view_sort,
        default_tz,
        scope,
        values.as_deref(),
        now,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn search_impl(
    data: &PgPool,
    schema: &TableSchema,
    query: &RecordQuery,
    view_filter: Option<FilterGroup>,
    view_sort: Vec<SortItem>,
    default_tz: Tz,
    scope: &Scope,
    formulas: Option<&[Value]>,
    now: DateTime<Utc>,
) -> Result<Page, AppError> {
    let visible = scope.visible_schema(schema);
    let full_schema = schema;
    let query_schema = formulas.map(|_| visible.query_schema());
    let schema = query_schema.as_ref().unwrap_or(&visible);
    let limit = query.limit()?;
    // 「现在」由调用方给：同一请求的各页共用（见 search_in_at）
    let ctx = QueryCtx {
        now,
        tz: query.tz(default_tz)?,
    };
    let base_filter: Option<&FilterGroup> = match &query.filter {
        Maybe::Skip => view_filter.as_ref(),
        Maybe::Set(f) => f.as_ref(),
    };
    let merged = scope.resolved_filter(schema, base_filter)?;
    let filter: Option<&FilterGroup> = merged.as_ref();
    let no_sort: Vec<SortItem> = Vec::new();
    let sort: &[SortItem] = match &query.sort {
        Maybe::Skip => view_sort.as_slice(),
        Maybe::Set(s) => s.as_deref().unwrap_or(&no_sort),
    };

    // 参数一律经 bind 传入，SQL 里不拼任何用户输入
    let mut q = SelectSql::default();
    let table_param = q.bind(Param::Text(schema.table_id.to_string()));
    let base_from = query_source(&mut q, &table_param, formulas)?;
    let mut filter_sql = String::new();
    if let Some(f) = filter {
        compile_filter(schema, f, &ctx, &mut q, &mut filter_sql)?;
    }
    if sort.len() > MAX_SORT_KEYS {
        return Err(invalid("sort", format!("最多 {MAX_SORT_KEYS} 个排序键")));
    }
    let sort_keys = sort_key_exprs(schema, sort)?;

    // 分组键（有的话）排在最前；它的 LATERAL、SELECT 列、游标都要跟着带上
    let mut from = base_from.clone();
    let mut extra_cols = String::new();
    let mut keys: Vec<KeyExpr> = Vec::with_capacity(1 + sort_keys.len());
    // (分组描述不用了，只要键的种类与游标指纹)
    let mut grouped: Option<(KeyKind, u64)> = None;
    let mut count_raw = None;
    let where_params = q.params.len();
    if let Some(g) = query.group_by.as_ref() {
        let f = validate_group_by(schema, g)?;
        if f.ty.is_derived() {
            return Err(invalid("groupBy.fieldId", "记录列表暂不支持按汇总字段分组"));
        }
        let gk = group_key_sql(f, g.granularity, ctx.tz, &mut q);
        if let Some(l) = &gk.lateral {
            from.push(' ');
            from.push_str(l);
        }
        use mt_core::stats::GroupOrder;
        let by_count = matches!(g.order, Some(GroupOrder::CountAsc | GroupOrder::CountDesc));
        let raw = if by_count {
            keys.push(KeyExpr::group_count(g.order == Some(GroupOrder::CountDesc)));
            count_raw = Some(gk.raw.clone());
            extra_cols.push_str(", r.group_count");
            "r.group_value"
        } else {
            gk.raw.as_str()
        };
        keys.push(group_key_expr(gk.kind, raw, f));
        // raw 给界面分组用；key 是按排序口径算的值（选项是序号），游标拿它比较
        extra_cols.push_str(&format!(
            ", CAST({} AS text) AS group_raw, CAST({} AS text) AS group_key",
            raw,
            keys.last().unwrap().sql(&mut q)
        ));
        grouped = Some((gk.kind, grouped_fingerprint(Some(g), sort)));
    }
    // WHERE 用到的前面这段参数；ORDER BY 绑的在后面，数总数时用不上
    keys.extend(sort_keys);
    if !keys.is_empty() {
        q.order_sql = order_sql(&keys, &mut q);
    }

    let mut where_sql = format!("r.table_id = {table_param}::uuid AND r.deleted_at IS NULL");
    if !filter_sql.trim().is_empty() {
        where_sql.push_str(" AND (");
        where_sql.push_str(&filter_sql);
        where_sql.push(')');
    }
    if scope.no_rows {
        where_sql.push_str(" AND FALSE");
    }
    let mut binding = std::collections::hash_map::DefaultHasher::new();
    use std::hash::{Hash, Hasher};
    (
        schema.table_id,
        scope.user_id,
        scope.role.map(|r| r.as_str()),
        scope.revision,
        ctx.tz.name(),
    )
        .hash(&mut binding);
    serde_json::to_string(&merged)
        .unwrap_or_default()
        .hash(&mut binding);
    let order_version = if sort.is_empty() && grouped.is_none() {
        sqlx::query_scalar::<_, i64>("SELECT order_version FROM mt_meta.table_def WHERE id=$1")
            .bind(schema.table_id)
            .fetch_optional(data)
            .await
            .map_err(db_error)?
            .unwrap_or_default()
    } else {
        0
    };
    if order_version != 0 {
        order_version.hash(&mut binding);
    }
    let salt = binding.finish();
    let base_where = where_sql.clone();
    if let Some(raw) = &count_raw {
        // 先对过滤后的完整分组计数，再在外层应用键集游标。
        from = format!(
            "(SELECT r.*, {raw} AS group_value, count(*) OVER (PARTITION BY {raw}) AS group_count FROM {from} WHERE {base_where}) r"
        );
        where_sql = "TRUE".into();
    }
    let first_page = query.cursor.is_none();
    if let Some(raw) = &query.cursor {
        let mut cursor = decode_cursor(raw)?;
        cursor.s ^= salt;
        where_sql.push_str(" AND ");
        where_sql.push_str(&match &grouped {
            Some((_, fingerprint)) => compile_grouped_cursor(&keys, *fingerprint, &cursor, &mut q)?,
            None => compile_cursor(schema, sort, &cursor, &mut q)?,
        });
    }
    let order_sql = if q.order_sql.is_empty() {
        "r.position ASC, r.id ASC".to_string()
    } else {
        q.order_sql.clone()
    };
    let limit_param = q.bind(Param::Text((limit + 1).to_string()));
    let total_col = match (first_page, &grouped) {
        (false, _) => "",
        // 分组：多选展开后一行变多行，total 要数记录数。PostgreSQL 的窗口函数不支持 COUNT(DISTINCT)，
        // 所以另查一次（不带 LATERAL，每条匹配的记录恰好一行）
        (true, Some(_)) => "",
        (true, None) => ", COUNT(*) OVER() AS total",
    };
    let sql = format!(
        "SELECT {COLS}{extra_cols}{total_col} FROM {from} WHERE {where_sql} \
         ORDER BY {order_sql} LIMIT {limit_param}::bigint"
    );

    let mut sel = sqlx::query_as::<_, RowDb>(&sql);
    for p in &q.params {
        sel = bind_param(sel, p);
    }
    let mut rows = sel.fetch_all(data).await.map_err(db_error)?;

    // 首页一定要给出 total（没有匹配的行就是 0），其余页不查
    let total = if !first_page {
        None
    } else if grouped.is_some() {
        let count_sql = format!("SELECT COUNT(*) FROM {base_from} WHERE {base_where}");
        let mut sel = sqlx::query_as::<_, (i64,)>(&count_sql);
        for p in &q.params[..where_params] {
            sel = bind_scalar(sel, p);
        }
        Some(sel.fetch_one(data).await.map_err(db_error)?.0)
    } else {
        Some(rows.first().and_then(|r| r.total).unwrap_or(0))
    };
    // 多取的那一行只用来判断还有没有下一页
    let has_more = rows.len() as i64 > limit;
    rows.truncate(limit as usize);
    let groups = grouped
        .as_ref()
        .map(|_| rows.iter().map(|r| r.group_raw.clone()).collect());
    let next_cursor = match rows.last() {
        Some(last) if has_more => {
            let keyed = last.data.as_object().cloned().unwrap_or_default();
            let mut cursor = next_cursor(
                schema,
                sort,
                &keyed,
                last.position,
                last.id,
                last.created_at,
                last.updated_at,
            );
            if let Some((kind, fingerprint)) = &grouped {
                cursor.s = *fingerprint;
                // 分组时排序键从组键算起，没有「默认顺序的 position」这一说
                if sort.is_empty() {
                    cursor.v.clear();
                }
                cursor.v.insert(
                    0,
                    value_from_sql_text(key_kind(kind), last.group_key.as_deref())?,
                );
            }
            if let Some(n) = last.group_count {
                cursor.v.insert(0, Value::from(n));
            }
            cursor.s ^= salt;
            Some(encode_cursor(&cursor))
        }
        _ => None,
    };
    let mut records = rows
        .iter()
        .map(|r| decode_row(&visible, r))
        .collect::<Result<Vec<_>, _>>()?;
    crate::rollup::attach(data, &visible, &mut records, ctx.tz, now).await?;
    for rec in &mut records {
        scope.strip_record_for(rec, full_schema);
    }
    Ok(Page {
        order_version,
        records,
        limit,
        next_cursor,
        total,
        groups,
    })
}

/// 组键在游标里的值类型：选项序号是整数，复选框是布尔。
fn key_kind(k: &KeyKind) -> ValueKind {
    match k {
        KeyKind::Choice => ValueKind::Int,
        KeyKind::Checkbox => ValueKind::Bool,
        KeyKind::Text => ValueKind::Text,
        KeyKind::Number => ValueKind::Number,
    }
}

fn bind_param<'q>(
    sel: sqlx::query::QueryAs<'q, Postgres, RowDb, sqlx::postgres::PgArguments>,
    p: &'q Param,
) -> sqlx::query::QueryAs<'q, Postgres, RowDb, sqlx::postgres::PgArguments> {
    match p {
        Param::Text(s) => sel.bind(s.as_str()),
        Param::TextArr(v) => sel.bind(v.as_slice()),
        Param::Bool(b) => sel.bind(*b),
    }
}

/// 同 bind_param，给只要一个数的查询用（数总数）。
pub(crate) fn bind_scalar<'q, O>(
    sel: sqlx::query::QueryAs<'q, Postgres, O, sqlx::postgres::PgArguments>,
    p: &'q Param,
) -> sqlx::query::QueryAs<'q, Postgres, O, sqlx::postgres::PgArguments> {
    match p {
        Param::Text(s) => sel.bind(s.as_str()),
        Param::TextArr(v) => sel.bind(v.as_slice()),
        Param::Bool(b) => sel.bind(*b),
    }
}

/// 这条记录属于哪张表：先查归属，再取字段。`/records/{id}` 这种只带记录 id 的接口用。
pub async fn schema_of(meta: &PgPool, id: Uuid) -> Result<TableSchema, AppError> {
    let table_id = sqlx::query_scalar!(
        "SELECT table_id FROM mt_data.record WHERE id = $1 AND deleted_at IS NULL",
        id
    )
    .fetch_optional(meta)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("记录"))?;
    crate::tables::load_schema(meta, table_id).await
}

/// 这条（没删的）记录在哪张表。只带记录 id 的接口要按表算权限范围时用。
pub async fn table_of(meta: &PgPool, id: Uuid) -> Result<Uuid, AppError> {
    sqlx::query_scalar!(
        "SELECT table_id FROM mt_data.record WHERE id = $1 AND deleted_at IS NULL",
        id
    )
    .fetch_optional(meta)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_found("记录"))
}

async fn live_row(data: &PgPool, id: Uuid) -> Result<RowDb, AppError> {
    sqlx::query_as::<_, RowDb>(LIVE_SQL)
        .bind(id)
        .fetch_optional(data)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("记录"))
}

/// 取一条记录。内部 / 后台路径（自动化 worker 重读触发记录、测试）用这个：没有请求身份，
/// 与「今天」有关的公式值按 UTC 算。有请求上下文的调用方用 [get_tz] 传请求时区，否则重跑预览与列表读到的值不一样。
pub async fn get(data: &PgPool, schema: &TableSchema, id: Uuid) -> Result<Record, AppError> {
    get_tz(data, schema, id, Tz::UTC).await
}

/// 同 [get]，派生值按 tz 算（TODAY()、带时间的日期落在本地的哪一天）。
pub async fn get_tz(
    data: &PgPool,
    schema: &TableSchema,
    id: Uuid,
    tz: Tz,
) -> Result<Record, AppError> {
    let row = live_row(data, id).await?;
    let mut rec = decode_row(schema, &row)?;
    crate::rollup::attach(
        data,
        schema,
        std::slice::from_mut(&mut rec),
        tz,
        time::now_ms(),
    )
    .await?;
    Ok(rec)
}

/// 带权限范围取一条（合同 API-M4 §3）：行不满足行级条件 → 404，与不存在不区分；
/// 结果里没有不可见字段。tz 用来算行级条件里的相对日期。
pub async fn get_in(
    data: &PgPool,
    schema: &TableSchema,
    id: Uuid,
    scope: &Scope,
    tz: Tz,
) -> Result<Record, AppError> {
    let row = live_row(data, id).await?;
    if row.table_id != schema.table_id || scope.no_rows {
        return Err(not_found("记录"));
    }
    if !row_in_scope(data, schema, id, scope, tz).await? {
        return Err(not_found("记录"));
    }
    let visible = scope.visible_schema(schema);
    let mut rec = decode_row(&visible, &row)?;
    crate::rollup::attach(
        data,
        &visible,
        std::slice::from_mut(&mut rec),
        tz,
        time::now_ms(),
    )
    .await?;
    scope.strip_record_for(&mut rec, schema);
    Ok(rec)
}

/// 依赖检环报错时要知道「环上哪些记录这个身份看得见」：从写上下文里取出权限与时区；
/// 没有请求上下文的路径（后台、导入计划以外的系统路径）按全部可见处理。
pub(crate) fn access_of(ctx: &crate::capture::WriteCtx) -> crate::links::Access<'_> {
    ctx.access.as_ref().map(|(sc, tz)| (sc, *tz))
}

/// 这条记录此刻满不满足行级条件：在同一条 SQL 里判定，与列表查询共用同一个编译器。
pub(crate) async fn row_in_scope<'e>(
    data: impl sqlx::Executor<'e, Database = Postgres>,
    schema: &TableSchema,
    id: Uuid,
    scope: &Scope,
    tz: Tz,
) -> Result<bool, AppError> {
    if scope.no_rows {
        return Ok(false);
    }
    let Some(rf) = &scope.row_filter else {
        return Ok(true);
    };
    let mut q = SelectSql::default();
    let id_param = q.bind(Param::Text(id.to_string()));
    let ctx = QueryCtx {
        now: time::now_ms(),
        tz,
    };
    let mut filter_sql = String::new();
    compile_filter(schema, rf, &ctx, &mut q, &mut filter_sql)?;
    let sql = format!(
        "SELECT 1 FROM mt_data.record r WHERE r.id = {id_param}::uuid AND r.deleted_at IS NULL \
         AND ({filter_sql})"
    );
    let mut sel = sqlx::query_as::<_, (i32,)>(&sql);
    for p in &q.params {
        sel = bind_scalar(sel, p);
    }
    Ok(sel.fetch_optional(data).await.map_err(db_error)?.is_some())
}

/// 这些记录里此刻没被删、且满足行级条件的（批量写与事件流用）。
pub async fn visible_ids(
    data: &PgPool,
    schema: &TableSchema,
    ids: &[Uuid],
    scope: &Scope,
    tz: Tz,
) -> Result<std::collections::HashSet<Uuid>, AppError> {
    if ids.is_empty() || scope.no_rows {
        return Ok(std::collections::HashSet::new());
    }
    let Some(rf) = &scope.row_filter else {
        let rows: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM mt_data.record WHERE id = ANY($1) AND table_id=$2 AND deleted_at IS NULL",
        )
        .bind(ids)
        .bind(schema.table_id)
        .fetch_all(data)
        .await
        .map_err(db_error)?;
        return Ok(rows.into_iter().collect());
    };
    let mut q = SelectSql::default();
    let table_param = q.bind(Param::Text(schema.table_id.to_string()));
    let ids_param = q.bind(Param::TextArr(
        ids.iter().map(ToString::to_string).collect(),
    ));
    let ctx = QueryCtx {
        now: time::now_ms(),
        tz,
    };
    let mut filter_sql = String::new();
    compile_filter(schema, rf, &ctx, &mut q, &mut filter_sql)?;
    let sql = format!(
        "SELECT r.id FROM mt_data.record r \
         WHERE r.table_id = {table_param}::uuid AND r.deleted_at IS NULL \
           AND r.id::text = ANY({ids_param}) AND ({filter_sql})"
    );
    let mut sel = sqlx::query_as::<_, (Uuid,)>(&sql);
    for p in &q.params {
        sel = bind_scalar(sel, p);
    }
    let rows = sel.fetch_all(data).await.map_err(db_error)?;
    Ok(rows.into_iter().map(|r| r.0).collect())
}

pub(crate) fn decode_row(schema: &TableSchema, row: &RowDb) -> Result<Record, AppError> {
    if row.table_id != schema.table_id {
        return Err(not_found("记录"));
    }
    let keyed = row.data.as_object().cloned().unwrap_or_default();
    Ok(decode_record(
        schema,
        row.id,
        row.version,
        &keyed,
        row.created_at,
        row.updated_at,
        row.created_by,
        row.updated_by,
    ))
}

// ───────────── 写 ─────────────

/// position 留 1024 的间隔（与表、字段的 position 同一套约定），方便以后在中间插入。
async fn next_position(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
) -> Result<i64, AppError> {
    sqlx::query_scalar(
        "SELECT COALESCE(MAX(position), 0) + 1024 FROM mt_data.record
         WHERE table_id = $1 AND deleted_at IS NULL",
    )
    .bind(table_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)
}

/// 在事务里插一条。自动编号在这里取号：UPDATE … RETURNING 会锁住表行，
/// 同一张表的并发插入在此排队，号不会重也不会跳空（事务回滚的号会被还回去）。
pub(crate) async fn insert_tx(
    tx: &mut Transaction<'_, Postgres>,
    schema: &TableSchema,
    ctx: &WriteCtx,
    mut keyed: Map<String, Value>,
) -> Result<Record, AppError> {
    let id = new_id();
    validate_members(tx, schema, None, &keyed).await?;
    // 附件：先验每个文件能不能放进这条记录的格子，并把值换成 file 表里的正本
    let attachments = crate::files::resolve_tx(tx, schema, id, None, &mut keyed).await?;
    // 关联：验目标 + 汇总要翻到对端的差异（镜像写等行插进去再做）
    let flips = crate::links::resolve_tx(tx, ctx, schema, id, None, &mut keyed).await?;
    if let Some(f) = schema.auto_number() {
        let n: i64 = sqlx::query_scalar(
            "UPDATE mt_meta.table_def SET auto_number_seq = auto_number_seq + 1
             WHERE id = $1 RETURNING auto_number_seq",
        )
        .bind(schema.table_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("表"))?;
        keyed.insert(f.key.clone(), Value::from(n));
    }
    let position = next_position(tx, schema.table_id).await?;
    let now = time::now_ms();
    // 公开表单没有成员身份。历史仍由写上下文标注 public_form。
    let author = (ctx.actor.kind != ActorKind::PublicForm).then_some(ctx.actor.user_id);
    let rec = decode_record(schema, id, 1, &keyed, now, now, author, author);
    // T3：入站 Webhook 触发的新建带来源事件，同一事件、同一节点在这张表只落一条（record_source_event_unique）
    let (source_event_id, source_step_key) = source_keys(ctx);
    sqlx::query!(
        "INSERT INTO mt_data.record
           (id, table_id, data, position, version, created_by, created_at, updated_by, updated_at,
            source_event_id, source_step_key)
         VALUES ($1, $2, $3, $4, 1, $5, $6, $5, $6, $7, $8)",
        id,
        schema.table_id,
        Value::Object(keyed),
        position,
        author,
        now,
        source_event_id,
        source_step_key
    )
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    crate::files::apply_tx(tx, id, &attachments).await?;
    crate::links::flip_tx(tx, ctx, flips).await?;
    check_row_tx(tx, ctx, schema, id, true).await?;
    Ok(rec)
}

/// 写上下文的 source 里带 `eventId` / `stepKey`（入站 Webhook 的运行，见 worker executor）就是要落来源。
fn source_keys(ctx: &WriteCtx) -> (Option<String>, Option<String>) {
    let Some(src) = &ctx.source else {
        return (None, None);
    };
    let key = |k: &str| {
        src.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    (key("eventId"), key("stepKey"))
}

/// 来源事件唯一索引的名字（迁移 0037）：(table_id, source_event_id, source_step_key)，worker 按它认重放。
pub const RECORD_SOURCE_EVENT_UNIQUE: &str = "record_source_event_unique";

/// 按来源事件找已建的那条记录（含已软删的：唯一索引盖着它们）。T3 的 worker 重试靠它做到只建一条。
pub async fn find_id_by_source(
    data: &PgPool,
    table_id: Uuid,
    event_id: &str,
    step_key: &str,
) -> Result<Option<Uuid>, AppError> {
    sqlx::query_scalar(
        "SELECT id FROM mt_data.record WHERE table_id = $1 AND source_event_id = $2 AND source_step_key = $3",
    )
    .bind(table_id)
    .bind(event_id)
    .bind(step_key)
    .fetch_optional(data)
    .await
    .map_err(db_error)
}

async fn validate_members(
    tx: &mut Transaction<'_, Postgres>,
    schema: &TableSchema,
    old: Option<&Map<String, Value>>,
    data: &Map<String, Value>,
) -> Result<(), AppError> {
    let mut ids = std::collections::BTreeSet::new();
    for field in schema
        .fields
        .iter()
        .filter(|f| f.ty == mt_core::field::FieldType::Collaborator)
    {
        let Some(list) = data.get(&field.key).and_then(Value::as_array) else {
            continue;
        };
        let previous = old
            .and_then(|m| m.get(&field.key))
            .and_then(Value::as_array);
        if previous == Some(list) {
            continue;
        }
        let multiple:Option<bool>=sqlx::query_scalar("SELECT (options->>'multiple')::boolean FROM mt_meta.field WHERE id=$1 AND deleted_at IS NULL FOR SHARE")
         .bind(field.id).fetch_optional(&mut **tx).await.map_err(db_error)?;
        if multiple.is_none() || (multiple == Some(false) && list.len() > 1) {
            return Err(mt_core::field::invalid(
                "data",
                "成员字段配置已变更，请刷新",
            ));
        }
        for id in list {
            if previous.is_some_and(|l| l.contains(id)) {
                continue;
            }
            ids.insert(
                serde_json::from_value::<Uuid>(id.clone())
                    .map_err(|_| mt_core::field::invalid("data", "无效的成员编号"))?,
            );
        }
    }
    if ids.is_empty() {
        return Ok(());
    }
    let ids: Vec<_> = ids.into_iter().collect();
    let count=sqlx::query_scalar::<_,Uuid>("SELECT m.user_id FROM mt_meta.workspace_member m JOIN mt_meta.app_user u ON u.id=m.user_id WHERE m.workspace_id=$1 AND m.user_id=ANY($2) AND u.status='active' AND u.deleted_at IS NULL FOR SHARE")
        .bind(crate::DEFAULT_WORKSPACE_ID).bind(&ids).fetch_all(&mut **tx).await.map_err(db_error)?.len();
    if count != ids.len() {
        return Err(mt_core::field::invalid("data", "成员不存在或已停用"));
    }
    Ok(())
}

async fn check_row_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &WriteCtx,
    schema: &TableSchema,
    id: Uuid,
    after: bool,
) -> Result<(), AppError> {
    // 等待行锁期间策略可能已经更新，旧的写请求必须重新加载。
    if let Some((sc, _)) = &ctx.access
        && let Some(role) = sc.role.filter(|role| *role != mt_core::role::Role::Owner)
    {
        let revision = sqlx::query_scalar::<_, i64>(
            "SELECT revision FROM mt_meta.table_policy WHERE table_id=$1 AND role=$2 FOR SHARE",
        )
        .bind(schema.table_id)
        .bind(role.as_str())
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .unwrap_or_default();
        if sc.revision != revision {
            return Err(AppError::new(
                ErrorCode::Forbidden,
                "权限已变化，请刷新重试",
            ));
        }
    }
    if let Some((sc, tz)) = &ctx.access
        && !row_in_scope(&mut **tx, schema, id, sc, *tz).await?
    {
        if !after {
            return Err(not_found("记录"));
        }
        return Err(AppError::new(
            ErrorCode::Forbidden,
            "保存后的记录不在你的权限范围内",
        ));
    }
    Ok(())
}

enum RecordWrite {
    Update,
    Delete,
}

async fn lock_live(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    write: RecordWrite,
) -> Result<RowDb, AppError> {
    // 普通编辑彼此互斥，但允许其他记录添加指向它的单向关联。软删需等引用方的 KEY SHARE 释放。
    let lock = match write {
        RecordWrite::Update => "FOR NO KEY UPDATE",
        RecordWrite::Delete => "FOR UPDATE",
    };
    sqlx::query_as::<_, RowDb>(&format!("{LIVE_SQL} {lock}"))
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("记录"))
}

/// 导入方案更新时只需要原值参与级联匹配，不计算派生值，也不在事务内再借一条连接。
pub(crate) async fn lock_update_data(
    tx: &mut Transaction<'_, Postgres>,
    schema: &TableSchema,
    id: Uuid,
    scope: &Scope,
) -> Result<Value, AppError> {
    let row = lock_live(tx, id, RecordWrite::Update).await?;
    Ok(decode_row(&scope.visible_schema(schema), &row)?.data)
}

/// 版本不符时的冲突错误。把「别人改成什么样」一并带上：前端不用再发一次请求就能展示差异。
/// 不标 retryable——重发同一个请求没用，得先拿到最新版本再合并。
fn write_conflict(expected: i32, current: &Record) -> AppError {
    AppError::new(ErrorCode::WriteConflict, "该记录已被他人修改，请刷新后重试").with_details(
        serde_json::json!({
            "expectedVersion": expected,
            "currentVersion": current.version,
            "current": current,
        }),
    )
}

fn check_version(expected: Option<i32>, current: &Record) -> Result<(), AppError> {
    match expected {
        Some(e) if e != current.version => Err(write_conflict(e, current)),
        _ => Ok(()),
    }
}

pub(crate) async fn update_tx(
    tx: &mut Transaction<'_, Postgres>,
    schema: &TableSchema,
    ctx: &WriteCtx,
    id: Uuid,
    expected_version: Option<i32>,
    patch: &Value,
) -> Result<Record, AppError> {
    // 先锁行再读版本：否则「读版本 → 校验 → 写」之间会被别人插队
    let row = lock_live(tx, id, RecordWrite::Update).await?;
    if row.table_id != schema.table_id {
        return Err(not_found("记录"));
    }
    check_row_tx(tx, ctx, schema, id, false).await?;
    let mut current = decode_row(schema, &row)?;
    if let Some((sc, _)) = &ctx.access {
        sc.strip_record_for(&mut current, schema);
    }
    check_version(expected_version, &current)?;
    let existing = row.data.as_object().cloned().unwrap_or_default();
    let mut keyed = normalize_write(schema, patch, Some(&existing))?;
    validate_members(tx, schema, Some(&existing), &keyed).await?;
    let attachments = crate::files::resolve_tx(tx, schema, id, Some(&existing), &mut keyed).await?;
    let flips = crate::links::resolve_tx(tx, ctx, schema, id, Some(&existing), &mut keyed).await?;
    let version = row.version + 1;
    let now = time::now_ms();
    let done = sqlx::query!(
        "UPDATE mt_data.record SET data = $3, version = $4, updated_by = $5, updated_at = $6
         WHERE id = $1 AND version = $2",
        id,
        row.version,
        Value::Object(keyed.clone()),
        version,
        ctx.actor.user_id,
        now
    )
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    if done.rows_affected() != 1 {
        return Err(write_conflict(row.version, &current));
    }
    crate::files::apply_tx(tx, id, &attachments).await?;
    crate::links::flip_tx(tx, ctx, flips).await?;
    check_row_tx(tx, ctx, schema, id, true).await?;
    Ok(decode_record(
        schema,
        id,
        version,
        &keyed,
        row.created_at,
        now,
        row.created_by,
        Some(ctx.actor.user_id),
    ))
}

pub(crate) async fn delete_tx(
    tx: &mut Transaction<'_, Postgres>,
    schema: &TableSchema,
    ctx: &WriteCtx,
    id: Uuid,
    expected_version: Option<i32>,
) -> Result<(), AppError> {
    let row = lock_live(tx, id, RecordWrite::Delete).await?;
    if row.table_id != schema.table_id {
        return Err(not_found("记录"));
    }
    check_row_tx(tx, ctx, schema, id, false).await?;
    let mut current = decode_row(schema, &row)?;
    if let Some((sc, _)) = &ctx.access {
        sc.strip_record_for(&mut current, schema);
    }
    check_version(expected_version, &current)?;
    let now = time::now_ms();
    // 回收站里「谁删的」只认人：自动化 / 系统删的是 NULL
    let deleted_by = (ctx.actor.kind == ActorKind::User).then_some(ctx.actor.user_id);
    sqlx::query!(
        "UPDATE mt_data.record
         SET deleted_at = $2, version = version + 1, updated_by = $3, updated_at = $2, deleted_by = $4
         WHERE id = $1",
        id,
        now,
        ctx.actor.user_id,
        deleted_by
    )
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    // 同事务把全库指向它的链接摘掉（D4）：回收站恢复不恢复链接。
    crate::links::unlink_tx(tx, schema, ctx, id).await?;
    crate::links::clear_record_edges_tx(tx, id).await?;
    Ok(())
}

/// `ctx` 可以直接传 Actor（普通写入），也可以带来源（表单提交）或身份（自动化）。
/// 新增一条。内部 / 后台路径（自动化 worker 的「新增记录」节点、测试）用这个：没有请求身份，
/// 回给调用方的派生值按 UTC 算。有请求上下文的调用方用 [insert_tz] 传请求时区，写响应才和随后的读一致。
pub async fn insert(
    data: &PgPool,
    schema: &TableSchema,
    ctx: impl Into<WriteCtx>,
    input: Value,
) -> Result<Record, AppError> {
    insert_tz(data, schema, ctx, input, Tz::UTC).await
}

/// 同 [insert]，响应里的派生值按 tz 算。
pub async fn insert_tz(
    data: &PgPool,
    schema: &TableSchema,
    ctx: impl Into<WriteCtx>,
    input: Value,
    tz: Tz,
) -> Result<Record, AppError> {
    let ctx = ctx.into();
    let mut tx = data.begin().await.map_err(db_error)?;
    let schema = &crate::tables::lock_write_schema(&mut tx, schema.table_id).await?;
    let keyed = normalize_write(schema, &input, None)?;
    set_write_context(&mut tx, &ctx).await?;
    let mut rec = insert_tx(&mut tx, schema, &ctx, keyed).await?;
    crate::links::check_dirty_tx(&mut tx, access_of(&ctx)).await?;
    crate::undo::enroll_tx(&mut tx, &ctx, schema, mt_core::undo::TxnKind::Insert).await?;
    crate::rollup::attach_on(
        &mut tx,
        schema,
        std::slice::from_mut(&mut rec),
        tz,
        time::now_ms(),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(rec)
}

/// 改一条。内部 / 后台路径（自动化 worker 的「更新记录」节点、测试）用这个，派生值按 UTC 算；
/// 有请求上下文的调用方用 [update_tz]。
pub async fn update(
    data: &PgPool,
    schema: &TableSchema,
    ctx: impl Into<WriteCtx>,
    id: Uuid,
    expected_version: Option<i32>,
    patch: Value,
) -> Result<Record, AppError> {
    update_tz(data, schema, ctx, id, expected_version, patch, Tz::UTC).await
}

/// 同 [update]，响应里的派生值按 tz 算。
#[allow(
    clippy::too_many_arguments,
    reason = "与 update 同形，多出的 tz 是请求时区"
)]
pub async fn update_tz(
    data: &PgPool,
    schema: &TableSchema,
    ctx: impl Into<WriteCtx>,
    id: Uuid,
    expected_version: Option<i32>,
    patch: Value,
    tz: Tz,
) -> Result<Record, AppError> {
    let (ctx, mut tx) = begin(data, ctx).await?;
    let schema = &crate::tables::lock_write_schema(&mut tx, schema.table_id).await?;
    let mut rec = update_tx(&mut tx, schema, &ctx, id, expected_version, &patch).await?;
    crate::links::check_dirty_tx(&mut tx, access_of(&ctx)).await?;
    crate::undo::enroll_tx(&mut tx, &ctx, schema, mt_core::undo::TxnKind::Update).await?;
    crate::rollup::attach_on(
        &mut tx,
        schema,
        std::slice::from_mut(&mut rec),
        tz,
        time::now_ms(),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(rec)
}

/// 软删。删除也占一个版本号：拿着旧版本的人不能「删掉别人刚改过的行」而不自知。
pub async fn delete(
    data: &PgPool,
    schema: &TableSchema,
    ctx: impl Into<WriteCtx>,
    id: Uuid,
    expected_version: Option<i32>,
) -> Result<(), AppError> {
    let (ctx, mut tx) = begin(data, ctx).await?;
    let schema = &crate::tables::lock_write_schema(&mut tx, schema.table_id).await?;
    delete_tx(&mut tx, schema, &ctx, id, expected_version).await?;
    crate::links::check_dirty_tx(&mut tx, access_of(&ctx)).await?;
    crate::undo::enroll_tx(&mut tx, &ctx, schema, mt_core::undo::TxnKind::Delete).await?;
    tx.commit().await.map_err(db_error)
}

/// 批量写：**单事务**，任何一条失败整体回滚。错误里的字段路径标到具体条目
/// （合同：`inserts[2].data.<fieldId>` 这种形状）。
/// 批量写。内部 / 后台路径与测试用这个，派生值按 UTC 算；有请求上下文的调用方用 [bulk_tz]。
pub async fn bulk(
    data: &PgPool,
    schema: &TableSchema,
    ctx: impl Into<WriteCtx>,
    req: BulkRequest,
) -> Result<BulkResult, AppError> {
    bulk_tz(data, schema, ctx, req, Tz::UTC).await
}

/// 同 [bulk]，响应里的派生值按 tz 算。
pub async fn bulk_tz(
    data: &PgPool,
    schema: &TableSchema,
    ctx: impl Into<WriteCtx>,
    req: BulkRequest,
    tz: Tz,
) -> Result<BulkResult, AppError> {
    req.check_size()?;
    // 同一次批量里的每条变更共享一个 bulkId：历史里能把「一次粘贴进来的一百行」认成一批
    let (ctx, mut tx) = begin(data, ctx.into().with_bulk_id(new_id())).await?;
    let schema = &crate::tables::lock_write_schema(&mut tx, schema.table_id).await?;
    let mut out = BulkResult::default();

    for (i, ins) in req.inserts.into_iter().enumerate() {
        let keyed = normalize_write(schema, &ins.data, None).map_err(|e| at("inserts", i, e))?;
        let rec = insert_tx(&mut tx, schema, &ctx, keyed)
            .await
            .map_err(|e| at("inserts", i, e))?;
        out.inserted.push(rec);
    }
    // 先按 id 排序再逐条加锁：两个并发批量以不同顺序锁同一批行会死锁
    let mut updates: Vec<(usize, BulkUpdate)> = req.updates.into_iter().enumerate().collect();
    updates.sort_by_key(|a| a.1.id);
    for (i, u) in updates {
        let rec = update_tx(&mut tx, schema, &ctx, u.id, u.expected_version, &u.data)
            .await
            .map_err(|e| at("updates", i, e))?;
        out.updated.push(rec);
    }
    let mut deletes: Vec<(usize, BulkDelete)> = req.deletes.into_iter().enumerate().collect();
    deletes.sort_by_key(|a| a.1.id);
    for (i, d) in deletes {
        delete_tx(&mut tx, schema, &ctx, d.id, d.expected_version)
            .await
            .map_err(|e| at("deletes", i, e))?;
        out.deleted.push(d.id.to_string());
    }
    crate::links::check_dirty_tx(&mut tx, access_of(&ctx)).await?;
    crate::undo::enroll_tx(&mut tx, &ctx, schema, mt_core::undo::TxnKind::Bulk).await?;
    let mut written: Vec<mt_core::Record> = out
        .inserted
        .iter()
        .chain(out.updated.iter())
        .cloned()
        .collect();
    crate::rollup::attach_on(&mut tx, schema, &mut written, tz, time::now_ms()).await?;
    tx.commit().await.map_err(db_error)?;
    let by_id: HashMap<_, _> = written.into_iter().map(|r| (r.id, r)).collect();
    for r in out.inserted.iter_mut().chain(out.updated.iter_mut()) {
        if let Some(computed) = by_id.get(&r.id) {
            r.derived = computed.derived.clone();
            r.formula_errors = computed.formula_errors.clone();
        }
    }
    Ok(out)
}

/// 带权限范围的新增（合同 API-M4 §3）：请求体里出现不可见或只读字段 → 403。
/// 落库仍用完整 schema（自动编号、创建时间这些照常写），只是回给调用方的记录里抹掉不可见字段。
pub async fn insert_in(
    data: &PgPool,
    schema: &TableSchema,
    ctx: impl Into<WriteCtx>,
    input: Value,
    scope: &Scope,
    tz: Tz,
) -> Result<Record, AppError> {
    scope.check_write(&input)?;
    // 写响应与随后的读用同一个请求时区：汇总筛选与公式里的 TODAY() 不会一个 UTC 一个本地
    let mut rec = insert_tz(data, schema, ctx.into().scoped(scope, tz), input, tz).await?;
    scope.strip_record_for(&mut rec, schema);
    Ok(rec)
}

/// 带权限范围的修改：请求体里出现不可见或只读字段 → 403；这条记录不满足行级条件 → 404。
#[allow(
    clippy::too_many_arguments,
    reason = "与 update 同形，多出的 scope / tz 是权限范围要的"
)]
pub async fn update_in(
    data: &PgPool,
    schema: &TableSchema,
    ctx: impl Into<WriteCtx>,
    id: Uuid,
    expected_version: Option<i32>,
    patch: Value,
    scope: &Scope,
    tz: Tz,
) -> Result<Record, AppError> {
    scope.check_write(&patch)?;
    if !scope.is_all() {
        get_in(data, schema, id, scope, tz).await?;
    }
    let mut rec = update_tz(
        data,
        schema,
        ctx.into().scoped(scope, tz),
        id,
        expected_version,
        patch,
        tz,
    )
    .await?;
    scope.strip_record_for(&mut rec, schema);
    Ok(rec)
}

pub struct AiWrite<'a> {
    pub target: Uuid,
    pub config: &'a crate::ai_cells::Config,
    pub remember: bool,
    pub version: i32,
    pub value: Value,
}

pub async fn update_ai(
    data: &PgPool,
    schema: &TableSchema,
    ctx: WriteCtx,
    id: Uuid,
    write: AiWrite<'_>,
    scope: &Scope,
    tz: Tz,
) -> Result<Record, AppError> {
    let patch = serde_json::json!({write.target.to_string():write.value});
    scope.check_write(&patch)?;
    let (ctx, mut tx) = begin(data, ctx.scoped(scope, tz)).await?;
    let mut current = crate::tables::lock_write_schema(&mut tx, schema.table_id).await?;
    let target = current
        .fields
        .iter_mut()
        .find(|f| f.id == write.target)
        .filter(|f| {
            mt_core::text_format::text_format_of(f.ty, &f.options)
                == mt_core::text_format::TextFormat::Ai
        })
        .ok_or_else(|| invalid("fieldId", "AI 字段已变化"))?;
    // 仅本次生成结果按普通 Markdown 文本写入。
    target.options = mt_core::field::FieldOptions::Text {
        format: mt_core::text_format::TextFormat::Markdown,
    };
    let schema = &current;
    let mut row = update_tx(&mut tx, schema, &ctx, id, Some(write.version), &patch).await?;
    crate::ai_cells::save(
        &mut tx,
        schema,
        &row,
        write.target,
        write.config,
        write.remember,
    )
    .await?;
    crate::rollup::attach_on(
        &mut tx,
        schema,
        std::slice::from_mut(&mut row),
        tz,
        time::now_ms(),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    scope.strip_record_for(&mut row, schema);
    Ok(row)
}

/// 带权限范围的删除：这条记录不满足行级条件 → 404。
pub async fn delete_in(
    data: &PgPool,
    schema: &TableSchema,
    ctx: impl Into<WriteCtx>,
    id: Uuid,
    expected_version: Option<i32>,
    scope: &Scope,
    tz: Tz,
) -> Result<(), AppError> {
    if !scope.is_all() {
        get_in(data, schema, id, scope, tz).await?;
    }
    delete(
        data,
        schema,
        ctx.into().scoped(scope, tz),
        id,
        expected_version,
    )
    .await
}

/// 带权限范围的批量写：每一条都先过 [Scope::check_write]，改、删的记录还得看得见；
/// 出错时字段路径标到具体条目（inserts[2].data.<fieldId>），整个批量回滚。
pub async fn bulk_in(
    data: &PgPool,
    schema: &TableSchema,
    ctx: impl Into<WriteCtx>,
    req: BulkRequest,
    scope: &Scope,
    tz: Tz,
) -> Result<BulkResult, AppError> {
    req.check_size()?;
    if !scope.is_all() {
        for (i, ins) in req.inserts.iter().enumerate() {
            scope
                .check_write(&ins.data)
                .map_err(|e| at("inserts", i, e))?;
        }
        for (i, u) in req.updates.iter().enumerate() {
            scope
                .check_write(&u.data)
                .map_err(|e| at("updates", i, e))?;
        }
        let ids: Vec<Uuid> = req
            .updates
            .iter()
            .map(|u| u.id)
            .chain(req.deletes.iter().map(|d| d.id))
            .collect();
        let visible = visible_ids(data, schema, &ids, scope, tz).await?;
        for (i, u) in req.updates.iter().enumerate() {
            if !visible.contains(&u.id) {
                return Err(item_not_found("updates", i));
            }
        }
        for (i, d) in req.deletes.iter().enumerate() {
            if !visible.contains(&d.id) {
                return Err(item_not_found("deletes", i));
            }
        }
    }
    let mut out = bulk_tz(data, schema, ctx.into().scoped(scope, tz), req, tz).await?;
    for r in out.inserted.iter_mut().chain(out.updated.iter_mut()) {
        scope.strip_record_for(r, schema);
    }
    Ok(out)
}

/// 开一个写事务，并先把操作者写进会话变量（变更捕获的触发器要读它，见 capture.rs）。
pub(crate) async fn begin(
    data: &PgPool,
    ctx: impl Into<WriteCtx>,
) -> Result<(WriteCtx, Transaction<'static, Postgres>), AppError> {
    let ctx = ctx.into();
    let mut tx = data.begin().await.map_err(db_error)?;
    set_write_context(&mut tx, &ctx).await?;
    Ok((ctx, tx))
}

/// 批量里某一条要改 / 删的记录看不见（或不存在）：404，路径指到这一条（updates[2].id）。
fn item_not_found(section: &str, index: usize) -> AppError {
    not_found("记录").with_details(serde_json::json!({
        "field": format!("{section}[{index}].id")
    }))
}

/// 批量里出错时，把字段路径标到具体条目上。
fn at(section: &str, index: usize, mut e: AppError) -> AppError {
    if let Some(d) = e.details.as_mut().and_then(Value::as_object_mut)
        && let Some(f) = d.get("field").and_then(Value::as_str).map(String::from)
    {
        d.insert(
            "field".into(),
            Value::String(format!("{section}[{index}].{f}")),
        );
    }
    e
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MoveRecord {
    pub record_id: Uuid,
    pub target_id: Uuid,
    pub after: bool,
    pub expected_version: i32,
    pub order_version: i64,
}

pub async fn move_record(
    pool: &PgPool,
    view: &mt_core::meta::View,
    input: MoveRecord,
    user: Uuid,
) -> Result<(), AppError> {
    let table = view.table_id;
    let cfg = &view.config;
    if view.kind != mt_core::meta::ViewKind::Grid
        || !cfg.sort.is_empty()
        || cfg.group_field_id.is_some()
        || cfg.filter.is_some()
        || input.record_id == input.target_id
    {
        return Err(invalid(
            "recordId",
            "仅可在无分组、筛选和排序的网格中移动到其他行",
        ));
    }
    let conflict = || AppError::new(ErrorCode::WriteConflict, "顺序或记录已发生变化，请刷新");
    let mut tx = pool.begin().await.map_err(db_error)?;
    let base=sqlx::query_scalar::<_,Uuid>("UPDATE mt_meta.table_def SET order_version=order_version+1 WHERE id=$1 AND deleted_at IS NULL AND order_version=$2 RETURNING base_id")
      .bind(table).bind(input.order_version).fetch_optional(&mut *tx).await.map_err(db_error)?.ok_or_else(conflict)?;
    sqlx::query("SELECT id FROM mt_meta.view_def WHERE id=$1 AND config_version=$2 AND deleted_at IS NULL FOR SHARE").bind(view.id).bind(view.config_version).fetch_optional(&mut *tx).await.map_err(db_error)?.ok_or_else(conflict)?;
    let mut pos = None;
    for _ in 0..2 {
        let (anchor,other)=sqlx::query_as::<_,(i64,Option<i64>)>(if input.after {
          "SELECT t.position,(SELECT position FROM mt_data.record WHERE table_id=$1 AND deleted_at IS NULL AND id<>$2 AND (position,id)>(t.position,t.id) ORDER BY position,id LIMIT 1) FROM mt_data.record t WHERE table_id=$1 AND id=$3 AND deleted_at IS NULL FOR UPDATE"
        }else{
          "SELECT t.position,(SELECT position FROM mt_data.record WHERE table_id=$1 AND deleted_at IS NULL AND id<>$2 AND (position,id)<(t.position,t.id) ORDER BY position DESC,id DESC LIMIT 1) FROM mt_data.record t WHERE table_id=$1 AND id=$3 AND deleted_at IS NULL FOR UPDATE"
        }).bind(table).bind(input.record_id).bind(input.target_id).fetch_optional(&mut *tx).await.map_err(db_error)?.ok_or_else(conflict)?;
        pos = match other {
            Some(n) if anchor.abs_diff(n) > 1 => {
                Some(((i128::from(anchor) + i128::from(n)) / 2) as i64)
            }
            None => anchor.checked_add(if input.after { 1024 } else { -1024 }),
            _ => None,
        };
        if pos.is_some() {
            break;
        }
        sqlx::query("WITH seq AS (SELECT id,row_number() OVER(ORDER BY position,id)*1024 AS n FROM mt_data.record WHERE table_id=$1 AND deleted_at IS NULL) UPDATE mt_data.record r SET position=seq.n FROM seq WHERE r.id=seq.id AND r.position<>seq.n").bind(table).execute(&mut *tx).await.map_err(db_error)?;
    }
    let changed=sqlx::query("UPDATE mt_data.record SET position=$1 WHERE table_id=$2 AND id=$3 AND version=$4 AND deleted_at IS NULL").bind(pos.ok_or_else(conflict)?).bind(table).bind(input.record_id).bind(input.expected_version).execute(&mut *tx).await.map_err(db_error)?;
    if changed.rows_affected() == 0 {
        return Err(conflict());
    }
    crate::audit::log(
        &mut tx,
        crate::audit::entry("record.move", "record")
            .base(Some(base))
            .of(Some(input.record_id))
            .by(user)
            .after(serde_json::json!({"targetId":input.target_id,"after":input.after})),
    )
    .await?;
    tx.commit().await.map_err(db_error)
}
