//! 汇总 / 查找引用的读路径（合同 API-M7 §2.2）：读时直算，一页一批 SQL。
//!
//! 每个 rollup 字段一条聚合 SQL：当页各行 link 数组 unnest 展开 → join 目标表存活行 →
//! group by 源记录 id 聚合。软删的目标行自动从聚合里消失——删记录摘链之外的第二重保险。
//! 字段失效（关联被删 / 目标表在回收站）时该列全为 null，不报错——坏字段不打挂整表读。
//! 数值聚合对脏数据兜底：目标值不是数字形状就按 NULL 跳过（合同 §2.2）。

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use serde_json::{Map, Value};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use mt_core::field::{FieldDef, FieldType, RollupAgg};
use mt_core::query::{
    Conj, FilterGroup, FilterNode, FilterOp, Param, QueryCtx, SelectSql, compile_filter,
};
use mt_core::record::{Record, TableSchema};

use mt_core::error::{AppError, ErrorCode};

use crate::error::db_error;

/// 查找引用（values）最多返回多少个原值（合同 API-M7 §0.3）。
const MAX_LOOKUP_ITEMS: usize = 100;

/// 按字段 UUID 记录不可用的依赖。业务校验错误只影响该列或该行，数据库错误仍使事务回滚。
type Diagnostics = HashMap<Uuid, Map<String, Value>>;

fn is_field_error(error: &AppError) -> bool {
    matches!(
        error.code,
        ErrorCode::ValidationFailed
            | ErrorCode::FilterFieldUnknown
            | ErrorCode::FieldInvalidated
            | ErrorCode::RollupAggTypeMismatch
    )
}

fn invalidated() -> AppError {
    AppError::new(ErrorCode::FieldInvalidated, "汇总引用的表或字段已失效")
}

/// 用于表元数据的依赖清单，包含筛选用到的目标字段和本表模板字段。
pub(crate) fn filter_refs(raw: &Value, source: Uuid, target: Uuid, refs: &mut Vec<(Uuid, Uuid)>) {
    match raw {
        Value::Object(obj) => {
            if let Some(id) = obj
                .get("fieldId")
                .and_then(Value::as_str)
                .and_then(|id| Uuid::parse_str(id).ok())
            {
                refs.push((target, id));
            }
            for v in obj.values() {
                filter_refs(v, source, target, refs);
            }
        }
        Value::Array(values) => {
            for v in values {
                filter_refs(v, source, target, refs);
            }
        }
        Value::String(s) => {
            for part in s.split("{{").skip(1) {
                if let Some((id, _)) = part.split_once("}}")
                    && let Ok(id) = Uuid::parse_str(id.trim())
                {
                    refs.push((source, id));
                }
            }
        }
        _ => {}
    }
}

/// 派生字段的聚合方式（rollup / conditionalRollup 共用）。
fn agg_of(f: &FieldDef) -> RollupAgg {
    f.rollup_options()
        .map(|(_, _, a)| a)
        .or_else(|| f.conditional_rollup_options().map(|(_, _, a, _)| a))
        .expect("派生字段必有 agg")
}

/// 只读调用用连接池，写响应必须传当前事务给 attach_on。
pub async fn attach(
    data: &PgPool,
    schema: &TableSchema,
    records: &mut [Record],
    default_tz: Tz,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    if !schema.fields.iter().any(|f| f.ty.is_derived()) || records.is_empty() {
        return Ok(());
    }
    let mut conn = data.acquire().await.map_err(db_error)?;
    attach_on(&mut conn, schema, records, default_tz, now).await
}

/// 在调用方的连接上计算写响应，能看到本次尚未提交的记录、关联和自动编号。
pub(crate) async fn attach_on(
    conn: &mut PgConnection,
    schema: &TableSchema,
    records: &mut [Record],
    default_tz: Tz,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    if !schema.fields.iter().any(|f| f.ty.is_derived()) || records.is_empty() {
        return Ok(());
    }
    let mut errors = Diagnostics::new();
    let mut internal = vec![];
    for field in &schema.fields {
        internal.extend(mt_core::formula::conditionals(field).unwrap_or_default());
    }
    let regular = schema
        .fields
        .iter()
        .filter(|f| matches!(f.ty, FieldType::Rollup | FieldType::ConditionalRollup))
        .map(|f| (f.id.to_string(), f));
    for (key, f) in regular.chain(internal.iter().map(|(key, f)| (key.clone(), f))) {
        let result = if f.invalidated {
            Err(invalidated())
        } else if f.ty == FieldType::Rollup {
            for_field(conn, schema, f, records, default_tz, now).await
        } else {
            for_conditional_field(conn, schema, f, records, default_tz, now, &mut errors).await
        };
        let values = match result {
            Ok(values) => values.into_iter().collect::<HashMap<_, _>>(),
            Err(e) if is_field_error(&e) => {
                for row in records.iter() {
                    errors
                        .entry(row.id)
                        .or_default()
                        .insert(f.id.to_string(), Value::String(e.message.clone()));
                }
                HashMap::new()
            }
            Err(e) => return Err(e),
        };
        for row in records.iter_mut() {
            let value = if errors
                .get(&row.id)
                .is_some_and(|m| m.contains_key(&f.id.to_string()))
            {
                Value::Null
            } else {
                values
                    .get(&row.id)
                    .cloned()
                    .unwrap_or_else(|| empty_value(agg_of(f)))
            };
            row.derived
                .get_or_insert_with(Map::new)
                .insert(key.clone(), value);
        }
    }
    mt_core::formula::attach_at(schema, records, default_tz, now);
    for row in records {
        if let Some(m) = &mut row.derived {
            for (key, _) in &internal {
                m.remove(key);
            }
            if let Some(errs) = errors.remove(&row.id) {
                for id in errs.keys() {
                    m.insert(id.clone(), Value::Null);
                }
                row.formula_errors.get_or_insert_with(Map::new).extend(errs);
            }
        }
    }
    Ok(())
}

/// 聚合空集的口径（合同 §2.2）：count 系与 sum 是 0，values 是 []，avg/min/max 是 null。
fn empty_value(agg: RollupAgg) -> Value {
    match agg {
        RollupAgg::Count
        | RollupAgg::CountFilled
        | RollupAgg::CountEmpty
        | RollupAgg::CountUnique
        | RollupAgg::Sum => Value::from(0),
        RollupAgg::Values => Value::Array(vec![]),
        RollupAgg::Avg | RollupAgg::Min | RollupAgg::Max => Value::Null,
    }
}

/// 把 SQL 片段里的 $N 占位符全部加 offset（$1→$5…）。
fn shift_placeholders(sql: &str, offset: usize) -> String {
    let mut out = String::with_capacity(sql.len() + 8);
    let bytes = sql.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let n: usize = sql[i + 1..j].parse().unwrap_or(0);
            out.push('$');
            out.push_str(&(n + offset).to_string());
            i = j;
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

/// 聚合表达式。别名约定：目标表实例叫 r（compile_filter 生成的条件写死 r.data），
/// 被汇总键用 $4（文本）。数值聚合把非数字形状 CAST 成 NULL 跳过。
/// values 的排序键由调用方给：link 路径 pr.ord（链接数组顺序），整表路径 r.created_at,r.id（插入顺序）。
fn agg_expr(agg: RollupAgg, numeric_target: bool, key_ph: usize, values_order: &str) -> String {
    let k = key_ph.to_string();
    let guard = format!(
        "CASE WHEN r.data->>${k} ~ '^-?[0-9]+([.][0-9]+)?$' THEN (r.data->>${k})::numeric END"
    );
    match agg {
        RollupAgg::Count => "COUNT(r.id)".into(),
        RollupAgg::CountFilled => format!("COUNT(r.data->>${k})"),
        RollupAgg::CountEmpty => format!("COUNT(*) - COUNT(r.data->>${k})"),
        RollupAgg::CountUnique => format!("COUNT(DISTINCT r.data->>${k})"),
        RollupAgg::Sum => format!("COALESCE(SUM({guard}), 0)"),
        RollupAgg::Avg => format!("AVG({guard})"),
        RollupAgg::Min | RollupAgg::Max => {
            if numeric_target {
                format!("{agg_sql}({guard})", agg_sql = agg.as_str().to_uppercase())
            } else {
                // 日期/文本：ISO 形状的字典序就是时间序
                format!("{}(r.data->>${k})", agg.as_str().to_uppercase())
            }
        }
        RollupAgg::Values => format!(
            "jsonb_agg(r.data->${k} ORDER BY {values_order}) FILTER (WHERE r.data->${k} IS NOT NULL AND r.data->${k} <> 'null'::jsonb)"
        ),
    }
}

/// 单个 rollup 字段对一批记录的聚合值：记录 id → 值。
async fn for_field(
    data: &mut PgConnection,
    schema: &TableSchema,
    field: &FieldDef,
    records: &[Record],
    default_tz: Tz,
    now: DateTime<Utc>,
) -> Result<Vec<(Uuid, Value)>, AppError> {
    let record_ids: Vec<Uuid> = records.iter().map(|r| r.id).collect();
    let record_ids = &record_ids[..];
    let (link_field_id, target_field_id, agg) = field.rollup_options().ok_or_else(invalidated)?;
    // 关联字段（必须在本表）与它指向的目标表
    let Some(link_field) = schema.get(link_field_id) else {
        return Err(invalidated());
    };
    let Some((target_table, _, _)) = link_field.link_options() else {
        return Err(invalidated());
    };
    // rollup options 存的是字段 id；聚合 SQL 需要目标表里的短键与类型。
    let Some((target_key, target_ty)) =
        target_field_info(data, target_table, target_field_id).await?
    else {
        return Err(invalidated());
    };
    let numeric_target = matches!(target_ty, FieldType::Number | FieldType::AutoNumber);

    // 目标行筛选：FilterGroup 原样存，读取时对目标表 schema 编译（别名约定见 agg_expr）。
    let filter = match &field.options {
        mt_core::field::FieldOptions::Rollup {
            filter: Some(raw), ..
        } => Some(
            serde_json::from_value::<FilterGroup>(raw.clone()).map_err(|e| {
                AppError::new(ErrorCode::ValidationFailed, format!("汇总筛选不合法：{e}"))
            })?,
        ),
        _ => None,
    };
    let mut q = SelectSql::default();
    let mut cond = String::new();
    if let Some(group) = &filter {
        let ctx = QueryCtx {
            now,
            tz: default_tz,
        };
        let target_schema = crate::tables::load_schema_on(data, target_table).await?;
        compile_filter(&target_schema, group, &ctx, &mut q, &mut cond)?;
        // SQL 里 $1-$4 已被 link 键 / 记录 id / 目标表 / 目标键占掉，筛选条件里的
        // 占位符整体平移，Postgres 的 $N 是显式编号，不挪就串参数。
        cond = shift_placeholders(&cond, 4);
    }

    let sql = format!(
        "WITH page AS ( \
             SELECT id, data->$1 AS links FROM mt_data.record \
             WHERE id = ANY($2) AND deleted_at IS NULL \
         ), pairs AS ( \
             SELECT p.id AS src, j.ord, (j.v->>0)::uuid AS target_id \
             FROM page p CROSS JOIN LATERAL jsonb_array_elements(p.links) WITH ORDINALITY AS j(v, ord) \
         ) \
         SELECT pr.src::text, COALESCE(({})::text, '') \
         FROM pairs pr JOIN mt_data.record r \
           ON r.id = pr.target_id AND r.table_id = $3 AND r.deleted_at IS NULL \
         {} \
         GROUP BY pr.src",
        agg_expr(agg, numeric_target, 4, "pr.ord"),
        if cond.is_empty() {
            String::new()
        } else {
            format!("AND {cond}")
        },
    );
    let mut sel = sqlx::query_as::<_, (String, String)>(&sql)
        .bind(&link_field.key)
        .bind(record_ids)
        .bind(target_table)
        .bind(&target_key);
    for p in &q.params {
        sel = match p {
            Param::Text(s) => sel.bind(s.as_str()),
            Param::TextArr(v) => sel.bind(v.as_slice()),
            Param::Bool(b) => sel.bind(*b),
        };
    }
    let rows: Vec<(String, String)> = sel.fetch_all(data).await.map_err(db_error)?;

    let mut out = Vec::with_capacity(rows.len());
    for (src, val) in rows {
        let id = match Uuid::parse_str(&src) {
            Ok(id) => id,
            Err(_) => continue,
        };
        out.push((id, convert_agg(agg, &val, numeric_target)));
    }
    Ok(out)
}

/// 数值文本 → JSON 数：整数形状输出 300 而不是 300.0（serde_json 的 i64/f64 不相等，
/// 前端也都按数比）；AVG 的 numeric 文本可能是 20.0000000000，整值时也归一成整数。
fn json_number(s: &str) -> Value {
    if let Ok(i) = s.parse::<i64>() {
        return Value::from(i);
    }
    if let Ok(f) = s.parse::<f64>() {
        if f.fract() == 0.0 && f.abs() < 9.0e15 {
            return Value::from(f as i64);
        }
        return serde_json::Number::from_f64(f)
            .map(Value::Number)
            .unwrap_or(Value::Null);
    }
    Value::Null
}

/// 聚合 SQL 的 COALESCE('') 文本 → JSON 值（两条读路径共用）。
fn convert_agg(agg: RollupAgg, val: &str, numeric_target: bool) -> Value {
    match agg {
        RollupAgg::Count
        | RollupAgg::CountFilled
        | RollupAgg::CountEmpty
        | RollupAgg::CountUnique => {
            if val.is_empty() {
                Value::Null
            } else {
                Value::from(val.parse::<i64>().unwrap_or(0))
            }
        }
        RollupAgg::Sum | RollupAgg::Avg | RollupAgg::Min | RollupAgg::Max => {
            if val.is_empty() {
                Value::Null
            } else if numeric_target {
                json_number(val)
            } else {
                Value::String(val.to_string())
            }
        }
        RollupAgg::Values => {
            let arr: Vec<Value> = serde_json::from_str(val).unwrap_or_default();
            Value::Array(arr.into_iter().take(MAX_LOOKUP_ITEMS).collect())
        }
    }
}

/// 重新核对运行时状态，兼容旧 schema 和元数据加载后目标被删的情况。
async fn target_field_info(
    data: &mut PgConnection,
    table_id: Uuid,
    field_id: Uuid,
) -> Result<Option<(String, FieldType)>, AppError> {
    let row = sqlx::query_as::<_, (String, String)>(
        "SELECT f.key, f.type FROM mt_meta.field f JOIN mt_meta.table_def t ON t.id=f.table_id
         WHERE f.id=$1 AND t.id=$2 AND f.deleted_at IS NULL AND t.deleted_at IS NULL",
    )
    .bind(field_id)
    .bind(table_id)
    .fetch_optional(data)
    .await
    .map_err(db_error)?;
    let Some((key, ty)) = row else {
        return Ok(None);
    };
    let ty = serde_json::from_value(Value::String(ty)).map_err(|_| invalidated())?;
    Ok(Some((key, ty)))
}

/// 条件汇总（M7-C）：filter 值里的 {{<本表字段id>}} 按本行数据求值后，对目标表全表聚合。
/// 相同代入结果的本行只查一次（家庭/财务场景账户数少，去重后查询数可控）。
async fn for_conditional_field(
    data: &mut PgConnection,
    schema: &TableSchema,
    field: &FieldDef,
    records: &[Record],
    default_tz: Tz,
    now: DateTime<Utc>,
    errors: &mut Diagnostics,
) -> Result<Vec<(Uuid, Value)>, AppError> {
    let Some((target_table, target_field_id, agg, filter_raw)) = field.conditional_rollup_options()
    else {
        return Err(invalidated());
    };
    let Some((target_key, target_ty)) =
        target_field_info(data, target_table, target_field_id).await?
    else {
        return Err(invalidated());
    };
    let numeric_target = matches!(target_ty, FieldType::Number | FieldType::AutoNumber);

    // 目标表 schema：filter 编译 / 失效兜底都用它。
    let target_schema = crate::tables::load_schema_on(data, target_table).await?;

    // 无 filter：全表一次聚合，所有行同值。
    let Some(filter_raw) = filter_raw else {
        let v = agg_whole_table(
            data,
            &target_schema,
            target_table,
            &target_key,
            agg,
            numeric_target,
            None,
            default_tz,
            now,
        )
        .await?;
        return Ok(records.iter().map(|r| (r.id, v.clone())).collect());
    };

    let filter = parse_filter(&filter_raw)?;
    // 目标字段或本表模板被删时不能再解释成「值为空」，尤其不能让负向规则匹配整表。
    check_refs(schema, &target_schema, &filter_raw)?;
    let mut buckets: HashMap<String, (FilterGroup, Vec<Uuid>)> = HashMap::new();
    for row in records {
        let mut group = filter.clone();
        if bind_filter(&mut group, schema, &target_schema, &row.data, row.id) == Some(false) {
            continue;
        }
        buckets
            .entry(serde_json::to_string(&group).expect("筛选树可序列化"))
            .or_insert_with(|| (group, Vec::new()))
            .1
            .push(row.id);
    }

    // 同一文本列的等值模板一次 GROUP BY 即可。只取本页请求的键，空值与无匹配的行保留空集口径。
    if let Some((key, rows)) = text_eq_keys(&target_schema, &buckets) {
        let sql = format!(
            "SELECT r.data->>$3::text AS bucket, COALESCE(({})::text, '')
             FROM mt_data.record r WHERE r.table_id=$1 AND r.deleted_at IS NULL
               AND r.data->>$3::text=ANY($4) GROUP BY bucket",
            agg_expr(agg, numeric_target, 2, "r.created_at, r.id")
        );
        let totals = sqlx::query_as::<_, (String, String)>(&sql)
            .bind(target_table)
            .bind(&target_key)
            .bind(key)
            .bind(rows.keys().collect::<Vec<_>>())
            .fetch_all(data)
            .await
            .map_err(db_error)?;
        let mut out = Vec::new();
        for (bucket, raw) in totals {
            let value = convert_agg(agg, &raw, numeric_target);
            out.extend(rows[&bucket].iter().map(|&id| (id, value.clone())));
        }
        return Ok(out);
    }

    let mut out = Vec::new();
    for (group, ids) in buckets.into_values() {
        match agg_whole_table(
            data,
            &target_schema,
            target_table,
            &target_key,
            agg,
            numeric_target,
            Some(&group),
            default_tz,
            now,
        )
        .await
        {
            Ok(value) => out.extend(ids.into_iter().map(|id| (id, value.clone()))),
            Err(e) if is_field_error(&e) => {
                for id in ids {
                    errors
                        .entry(id)
                        .or_default()
                        .insert(field.id.to_string(), Value::String(e.message.clone()));
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

fn text_eq_keys<'a>(
    target: &'a TableSchema,
    buckets: &HashMap<String, (FilterGroup, Vec<Uuid>)>,
) -> Option<(&'a str, HashMap<String, Vec<Uuid>>)> {
    let mut key = None;
    let mut rows: HashMap<String, Vec<Uuid>> = HashMap::new();
    for (group, ids) in buckets.values() {
        let [FilterNode::Rule(rule)] = group.children.as_slice() else {
            return None;
        };
        let field = target.get_str(&rule.field_id)?;
        if rule.op != FilterOp::Eq
            || !matches!(field.ty, FieldType::SingleLineText | FieldType::LongText)
            || key.is_some_and(|k| k != field.key.as_str())
        {
            return None;
        }
        key = Some(field.key.as_str());
        rows.entry(rule.value.as_ref()?.as_str()?.to_owned())
            .or_default()
            .extend(ids);
    }
    Some((key?, rows))
}

fn parse_filter(raw: &Value) -> Result<FilterGroup, AppError> {
    serde_json::from_value(raw.clone()).map_err(|e| mt_core::field::invalid("options.filter", e))
}

fn check_refs(schema: &TableSchema, target: &TableSchema, raw: &Value) -> Result<(), AppError> {
    let mut refs = vec![];
    filter_refs(raw, schema.table_id, target.table_id, &mut refs);
    for (table, id) in refs {
        let fields = if table == target.table_id {
            target
        } else {
            schema
        };
        if fields
            .get(id)
            .is_none_or(|f| f.invalidated || f.ty.is_derived())
        {
            return Err(mt_core::field::invalid(
                "options.filter",
                format!("筛选字段 {id} 不存在、已失效或为派生列"),
            ));
        }
    }
    Ok(())
}

/// 保存筛选时就检查字段、算子及参数。模板用本表同类型的非空样本代入，不读取用户记录。
pub(crate) fn validate_filter(
    schema: Option<&TableSchema>,
    target: &TableSchema,
    raw: &Value,
) -> Result<(), AppError> {
    let mut filter = parse_filter(raw)?;
    if let Some(schema) = schema {
        check_refs(schema, target, raw)?;
        let mut sample = Map::new();
        for f in &schema.fields {
            let value = match f.ty {
                FieldType::Number | FieldType::AutoNumber => serde_json::json!(1),
                FieldType::Checkbox => Value::Bool(true),
                FieldType::Date => serde_json::json!("2026-01-01"),
                FieldType::DateTime | FieldType::CreatedAt | FieldType::UpdatedAt => {
                    serde_json::json!("2026-01-01T00:00:00Z")
                }
                FieldType::MultiSelect | FieldType::Link | FieldType::Collaborator => {
                    serde_json::json!([Uuid::nil()])
                }
                _ => serde_json::json!(Uuid::nil()),
            };
            sample.insert(f.id.to_string(), value);
        }
        if bind_filter(
            &mut filter,
            schema,
            target,
            &Value::Object(sample),
            Uuid::nil(),
        )
        .is_some()
            && raw.to_string().contains("{{")
        {
            return Err(mt_core::field::invalid(
                "options.filter",
                "本行字段模板无效",
            ));
        }
    }
    compile_filter(
        target,
        &filter,
        &QueryCtx {
            now: mt_core::time::now_ms(),
            tz: Tz::UTC,
        },
        &mut SelectSql::default(),
        &mut String::new(),
    )
}

/// 整值模板保留类型。嵌入文本逐个替换，多个模板相邻时也能正确识别。
fn substitute(value: &mut Value, row: &Value) {
    match value {
        Value::Array(items) => {
            for item in items.iter_mut() {
                substitute(item, row);
            }
            items.retain(|v| !v.is_null());
        }
        Value::String(s) if s.contains("{{") => {
            let lookup = |id: &str| row.get(id.trim()).cloned().unwrap_or(Value::Null);
            if let Some(id) = s.strip_prefix("{{").and_then(|s| s.strip_suffix("}}"))
                && !id.contains("}}")
            {
                *value = lookup(id);
                return;
            }
            let mut out = String::new();
            let mut rest = s.as_str();
            while let Some((prefix, suffix)) = rest.split_once("{{") {
                let Some((id, tail)) = suffix.split_once("}}") else {
                    break;
                };
                out.push_str(prefix);
                match lookup(id) {
                    Value::String(v) => out.push_str(&v),
                    v @ (Value::Number(_) | Value::Bool(_)) => out.push_str(&v.to_string()),
                    _ => {}
                }
                rest = tail;
            }
            out.push_str(rest);
            *s = out;
        }
        _ => {}
    }
}

/// 空模板的正向规则恒假，否定规则恒真。在原 AND / OR 树内折叠常量，
/// 不增加筛选深度，也不把空值当作缺少参数传入 SQL 编译器。
fn bind_filter(
    group: &mut FilterGroup,
    schema: &TableSchema,
    target: &TableSchema,
    row: &Value,
    id: Uuid,
) -> Option<bool> {
    if group.children.is_empty() {
        return Some(true);
    }
    let and = group.conj != Conj::Or;
    let mut keep = Vec::new();
    for mut child in std::mem::take(&mut group.children) {
        let constant = match &mut child {
            FilterNode::Group(g) => bind_filter(g, schema, target, row, id),
            FilterNode::Rule(rule) => {
                let points_here = target
                    .get_str(&rule.field_id)
                    .and_then(|f| f.link_options())
                    .is_some_and(|(table, _, _)| table == schema.table_id);
                let record_ref = rule
                    .value
                    .as_ref()
                    .and_then(Value::as_str)
                    .is_some_and(|s| {
                        matches!(s, "{{record.id}}" | "{{recordId}}")
                            || schema
                                .primary()
                                .is_some_and(|f| s == format!("{{{{{}}}}}", f.id))
                    });
                if points_here && record_ref {
                    rule.value = Some(serde_json::json!([id]));
                } else if let Some(v) = &mut rule.value {
                    substitute(v, row);
                }
                if let Some(v) = &mut rule.value2 {
                    substitute(v, row);
                }
                let empty = [&rule.value, &rule.value2]
                    .into_iter()
                    .flatten()
                    .any(|v| v.is_null() || v.as_array().is_some_and(Vec::is_empty));
                empty.then_some({
                    matches!(
                        rule.op,
                        FilterOp::Neq
                            | FilterOp::Nieq
                            | FilterOp::NotContains
                            | FilterOp::NotContainsAll
                            | FilterOp::NotIn
                    )
                })
            }
        };
        match constant {
            Some(v) if v != and => return Some(v),
            Some(_) => {}
            None => keep.push(child),
        }
    }
    group.children = keep;
    group.children.is_empty().then_some(and)
}

/// 对目标表全表跑一次聚合（可选 filter）。返回空集口径值；查询失败整列置 null 由调用方兜底。
#[allow(
    clippy::too_many_arguments,
    reason = "聚合 SQL 的每段输入都是独立维度（表/schema/键/agg/筛选），打包反而遮语义"
)]
async fn agg_whole_table(
    data: &mut PgConnection,
    target_schema: &TableSchema,
    target_table: Uuid,
    target_key: &str,
    agg: RollupAgg,
    numeric_target: bool,
    filter: Option<&FilterGroup>,
    default_tz: Tz,
    now: DateTime<Utc>,
) -> Result<Value, AppError> {
    let mut q = SelectSql::default();
    let mut cond = String::new();
    if let Some(group) = filter {
        let ctx = QueryCtx {
            now,
            tz: default_tz,
        };
        compile_filter(target_schema, group, &ctx, &mut q, &mut cond)?;
        // 表条件占了 $1，筛选占位符整体平移。
        cond = shift_placeholders(&cond, 2);
    }
    let sql = format!(
        "SELECT COALESCE(({})::text, '') FROM mt_data.record r \
         WHERE r.table_id = $1 AND r.deleted_at IS NULL {}",
        agg_expr(agg, numeric_target, 2, "r.created_at, r.id"),
        if cond.is_empty() {
            String::new()
        } else {
            format!("AND {cond}")
        },
    );
    let mut sel = sqlx::query_as::<_, (String,)>(&sql)
        .bind(target_table)
        .bind(target_key);
    for p in &q.params {
        sel = match p {
            Param::Text(s) => sel.bind(s.as_str()),
            Param::TextArr(v) => sel.bind(v.as_slice()),
            Param::Bool(b) => sel.bind(*b),
        };
    }
    let row: (String,) = sel.fetch_one(data).await.map_err(db_error)?;
    Ok(convert_agg(agg, &row.0, numeric_target))
}
