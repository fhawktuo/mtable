//! 导入时把关联名称解析为已有记录，按当前行的上级关联筛选候选。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono_tz::Tz;
use mt_core::error::{AppError, ErrorCode};
use mt_core::field::{FieldDef, FieldOptions, FieldType, LinkFilter};
use mt_core::import::PlanTarget;
use mt_core::query::{Param, QueryCtx, SelectSql, compile_filter};
use mt_core::record::{TableSchema, normalize_write};
use mt_core::scope::Scope;
use serde::Serialize;
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{PendingRow, link_names::Names};
use crate::{Pools, capture::WriteCtx, error::db_error};

pub(super) struct LinkImport {
    pub(super) target: TableSchema,
    filter: Option<LinkFilter>,
    parent_key: Option<String>,
    multiple: bool,
    scope: Scope,
}

pub(super) type LinkImports = BTreeMap<Uuid, LinkImport>;

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedLink {
    pub field_id: Uuid,
    pub target_table_id: Uuid,
    pub name: String,
}

/// 并行导入自动新增时，按表 ID 顺序加事务锁，避免两个导入同时新增同名记录。
pub(super) async fn lock_group<'a>(
    tx: &mut Transaction<'_, Postgres>,
    source: Uuid,
    links: impl IntoIterator<Item = &'a LinkImports>,
) -> Result<BTreeMap<Uuid, TableSchema>, AppError> {
    let tables: BTreeSet<_> = links
        .into_iter()
        .flat_map(|m| m.values().map(|l| l.target.table_id))
        .collect();
    let mut schemas = BTreeMap::new();
    if tables.is_empty() {
        return Ok(schemas);
    }
    for table in tables.union(&BTreeSet::from([source])) {
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended('mtable.import.link:' || $1::text, 0))",
        )
        .bind(table.to_string())
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    }
    // 每批只加载一次目标表的最新约束，与本事务的新增记录共用结构锁。
    for id in tables {
        schemas.insert(id, crate::tables::lock_write_schema(tx, id).await?);
    }
    Ok(schemas)
}

pub(super) async fn load(
    pools: &Pools,
    schema: &TableSchema,
    fields: Vec<Uuid>,
    scopes: Option<&BTreeMap<Uuid, Scope>>,
) -> Result<LinkImports, AppError> {
    let mut links = BTreeMap::new();
    for id in fields {
        let Some(field) = schema.get(id) else {
            continue;
        };
        let FieldOptions::Link {
            table_id,
            multiple,
            filter,
            ..
        } = &field.options
        else {
            continue;
        };
        if field.invalidated {
            return Err(AppError::new(
                ErrorCode::FieldInvalidated,
                format!("关联字段「{}」的目标表已删除", field.name),
            ));
        }
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM mt_meta.table_def WHERE id = $1 AND deleted_at IS NULL)",
        )
        .bind(table_id)
        .fetch_one(&pools.meta)
        .await
        .map_err(db_error)?;
        if !active {
            return Err(AppError::new(
                ErrorCode::FieldInvalidated,
                format!("关联字段「{}」的目标表已删除", field.name),
            ));
        }
        let scope = match scopes {
            None => Scope::all(),
            Some(scopes) => scopes
                .get(table_id)
                .cloned()
                .ok_or_else(|| AppError::new(ErrorCode::Forbidden, "没有关联目标表的读取权限"))?,
        };
        let linked = crate::tables::load_schema(&pools.meta, *table_id).await?;
        let primary = linked
            .primary()
            .ok_or_else(|| AppError::internal("关联目标表没有主字段"))?;
        if scope.hides(primary.id) {
            return Err(AppError::new(
                ErrorCode::Forbidden,
                "关联目标表的主字段不可见",
            ));
        }
        let filter: Option<LinkFilter> = filter
            .as_ref()
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()
            .map_err(|_| AppError::internal("关联筛选配置无效"))?;
        let parent_key = if let Some(rule) = &filter {
            if !schema
                .get(rule.source_field_id)
                .is_some_and(|f| f.ty.is_link())
                || scope.hides(rule.target_field_id)
            {
                return Err(AppError::new(ErrorCode::Forbidden, "关联筛选字段不可用"));
            }
            let parent = linked
                .get(rule.target_field_id)
                .filter(|f| f.ty.is_link())
                .ok_or_else(|| AppError::internal("关联筛选字段已删除"))?;
            Some(parent.key.clone())
        } else {
            None
        };
        links.insert(
            field.id,
            LinkImport {
                target: linked,
                filter,
                parent_key,
                multiple: *multiple,
                scope,
            },
        );
    }
    Ok(links)
}

pub(super) fn ids(value: Option<&Value>) -> Vec<Uuid> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().and_then(|s| Uuid::parse_str(s).ok()))
        .collect()
}

#[derive(Clone)]
struct Candidate {
    id: Uuid,
    parents: Vec<Uuid>,
}

type Candidates = HashMap<String, Vec<Candidate>>;

fn hits<'a>(found: &'a Candidates, name: &str, parents: Option<&[Uuid]>) -> Vec<&'a Candidate> {
    found
        .get(name)
        .into_iter()
        .flatten()
        .filter(|c| parents.is_none_or(|p| c.parents.iter().any(|x| p.contains(x))))
        .collect()
}

/// 先解析上级，再解析下级；映射列的排列顺序不影响结果。
fn resolve(
    id: Uuid,
    patch: &Value,
    links: &LinkImports,
    candidates: &BTreeMap<Uuid, Candidates>,
    resolved: &mut BTreeMap<Uuid, Vec<Uuid>>,
    visiting: &mut HashSet<Uuid>,
) -> Result<Vec<Uuid>, (Uuid, String)> {
    if let Some(ids) = resolved.get(&id) {
        return Ok(ids.clone());
    }
    let raw = patch
        .get(id.to_string())
        .and_then(Value::as_str)
        .unwrap_or_default();
    if raw.is_empty() {
        return Ok(vec![]);
    }
    let link = links
        .get(&id)
        .ok_or_else(|| (id, "请先导入上级关联字段".into()))?;
    if !visiting.insert(id) {
        return Err((id, "关联筛选存在循环".into()));
    }
    let parents = if let Some(rule) = &link.filter {
        let parents = resolve(
            rule.source_field_id,
            patch,
            links,
            candidates,
            resolved,
            visiting,
        )?;
        if parents.is_empty() {
            return Err((id, "请先填写上级关联".into()));
        }
        Some(parents)
    } else {
        None
    };
    let found = &candidates[&id];
    let names = Names::parse(raw, link.multiple).map_err(|e| (id, e))?;
    let mut result = Vec::new();
    for name in names
        .choose(|name| !hits(found, name, parents.as_deref()).is_empty())
        .map_err(|e| (id, e))?
    {
        let hits = hits(found, name, parents.as_deref());
        let hit = match hits.as_slice() {
            [] => return Err((id, format!("找不到符合条件的关联记录：{name}"))),
            [hit] => hit.id,
            _ => return Err((id, format!("关联名称不唯一：{name}"))),
        };
        if !result.contains(&hit) {
            result.push(hit);
        }
    }
    visiting.remove(&id);
    resolved.insert(id, result.clone());
    Ok(result)
}

pub(super) async fn resolve_chunk(
    pools: &Pools,
    target: &PlanTarget,
    links: &LinkImports,
    rows: &mut [PendingRow],
    tz: Tz,
) -> Result<(), AppError> {
    if links.is_empty() {
        return Ok(());
    }
    let mut found = BTreeMap::new();
    for (id, link) in links {
        // 旧格式一格可展开数百个候选。边解析边查，避免整块暂存未命中的长名称。
        let key = id.to_string();
        let names = rows
            .iter()
            .filter(|r| r.err.is_none())
            .filter_map(|r| Names::parse(r.patch.get(&key)?.as_str()?, link.multiple).ok())
            .flat_map(|cell| cell.candidates());
        let mut matched = Candidates::new();
        let mut batch = BTreeSet::new();
        let mut bytes = 0;
        for name in names {
            if matched.contains_key(&name) || batch.contains(&name) {
                continue;
            }
            if batch.len() == 4096 || bytes + name.len() > 1024 * 1024 {
                matched
                    .extend(candidates(&pools.data, link, std::mem::take(&mut batch), tz).await?);
                bytes = 0;
            }
            bytes += name.len();
            batch.insert(name);
        }
        matched.extend(candidates(&pools.data, link, batch, tz).await?);
        found.insert(*id, matched);
    }
    for row in rows.iter_mut().filter(|r| r.err.is_none()) {
        let mut resolved = BTreeMap::new();
        for id in links.keys() {
            if let Err((bad, reason)) = resolve(
                *id,
                &row.patch,
                links,
                &found,
                &mut resolved,
                &mut HashSet::new(),
            ) {
                let col = target.columns.iter().find(|c| c.field_id == bad);
                let raw = row
                    .patch
                    .get(bad.to_string())
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                row.err = Some((
                    col.map(|c| c.column_name.clone()).unwrap_or_default(),
                    reason,
                    raw,
                ));
                break;
            }
        }
        if row.err.is_none() {
            for (id, ids) in resolved {
                row.patch[id.to_string()] = json!(ids);
            }
        }
    }
    Ok(())
}

/// 普通导入和预览用连接池，自动新增在当前事务内查，能读到刚创建的记录。
/// 文本和自动编号均按主字段的原始文本精确匹配（如 01 不匹配编号 1）。
async fn candidates(
    db: impl sqlx::Executor<'_, Database = Postgres>,
    link: &LinkImport,
    names: BTreeSet<String>,
    tz: Tz,
) -> Result<Candidates, AppError> {
    if names.is_empty() || link.scope.no_rows {
        return Ok(Candidates::new());
    }
    let primary = link
        .target
        .primary()
        .ok_or_else(|| AppError::internal("关联目标表没有主字段"))?;
    let mut q = SelectSql::default();
    let table = q.bind(Param::Text(link.target.table_id.to_string()));
    let key = q.bind(Param::Text(primary.key.clone()));
    let values = q.bind(Param::TextArr(names.into_iter().collect()));
    let parent = match &link.parent_key {
        Some(key) => format!("r.data -> {}::text", q.bind(Param::Text(key.clone()))),
        None => "NULL::jsonb".to_string(),
    };
    let mut sql = format!(
        "SELECT r.id, r.data ->> {key}::text, {parent} FROM mt_data.record r WHERE r.table_id = {table}::uuid \
         AND r.deleted_at IS NULL AND r.data ->> {key}::text = ANY({values}::text[])",
    );
    append_scope(link, tz, &mut q, &mut sql)?;
    let mut query = sqlx::query_as::<_, (Uuid, String, Option<Value>)>(&sql);
    for p in &q.params {
        query = crate::records::bind_scalar(query, p);
    }
    let rows = query.fetch_all(db).await.map_err(db_error)?;
    let mut found = Candidates::new();
    for (id, name, parents) in rows {
        found.entry(name).or_default().push(Candidate {
            id,
            parents: ids(parents.as_ref()),
        });
    }
    Ok(found)
}

fn append_scope(
    link: &LinkImport,
    tz: Tz,
    q: &mut SelectSql,
    sql: &mut String,
) -> Result<(), AppError> {
    if let Some(group) = &link.scope.row_filter {
        sql.push_str(" AND ");
        compile_filter(
            &link.scope.visible_schema(&link.target),
            group,
            &QueryCtx {
                now: mt_core::time::now_ms(),
                tz,
            },
            q,
            sql,
        )?;
    }
    Ok(())
}

/// 按 ID 沿用的中间层没有经过名称匹配。每条都必须仍和上级有交集。
pub(super) async fn check_inherited(
    db: &mut sqlx::PgConnection,
    link: &LinkImport,
    inherited: &[Uuid],
    parents: &[Uuid],
    tz: Tz,
) -> Result<(), AppError> {
    let invalid = || {
        AppError::new(
            ErrorCode::ValidationFailed,
            "上级关联不符合筛选条件，请重新核对",
        )
    };
    let key = link.parent_key.as_ref().ok_or_else(invalid)?;
    if link.scope.no_rows || parents.is_empty() || inherited.is_empty() {
        return Err(invalid());
    }
    let mut q = SelectSql::default();
    let table = q.bind(Param::Text(link.target.table_id.to_string()));
    let ids = q.bind(Param::TextArr(
        inherited.iter().map(Uuid::to_string).collect(),
    ));
    let key = q.bind(Param::Text(key.clone()));
    let values = q.bind(Param::TextArr(
        parents.iter().map(Uuid::to_string).collect(),
    ));
    let mut sql = format!(
        "SELECT r.id FROM mt_data.record r WHERE r.table_id = {table}::uuid \
         AND r.id = ANY({ids}::uuid[]) AND r.deleted_at IS NULL AND (r.data -> {key}::text) ?| {values}::text[]",
    );
    append_scope(link, tz, &mut q, &mut sql)?;
    let mut query = sqlx::query_as::<_, (Uuid,)>(&sql);
    for p in &q.params {
        query = crate::records::bind_scalar(query, p);
    }
    let rows = query.fetch_all(db).await.map_err(db_error)?;
    if rows.len() != inherited.len() {
        return Err(invalid());
    }
    Ok(())
}

fn visit(
    id: Uuid,
    links: &LinkImports,
    visiting: &mut HashSet<Uuid>,
    done: &mut HashSet<Uuid>,
    order: &mut Vec<Uuid>,
) -> Result<(), (Uuid, String)> {
    if done.contains(&id) {
        return Ok(());
    }
    if !visiting.insert(id) {
        return Err((id, "关联筛选存在循环".into()));
    }
    if let Some(rule) = links.get(&id).and_then(|link| link.filter.as_ref()) {
        visit(rule.source_field_id, links, visiting, done, order)?;
    }
    visiting.remove(&id);
    done.insert(id);
    order.push(id);
    Ok(())
}

/// 新增时实际回填的来源、目标字段对。按目标表的筛选逐级向上。
pub(super) fn creation_path<'a>(
    id: Uuid,
    links: &LinkImports,
    target: &'a TableSchema,
) -> Result<Vec<(Uuid, &'a FieldDef)>, String> {
    let mut path = Vec::new();
    let mut rule = links[&id].filter.clone();
    let mut seen = HashSet::new();
    while let Some(current) = rule {
        if !seen.insert(current.target_field_id) {
            return Err("关联筛选存在循环".into());
        }
        let parent_field = target
            .get(current.target_field_id)
            .ok_or("上级关联字段不存在")?;
        path.push((current.source_field_id, parent_field));
        let parent_filter: Option<LinkFilter> = match &parent_field.options {
            FieldOptions::Link { filter, .. } => filter
                .as_ref()
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()
                .map_err(|_| "关联筛选配置无效")?,
            _ => return Err("上级关联字段无效".into()),
        };
        let Some(parent_rule) = parent_filter else {
            break;
        };
        let source_rule = links
            .get(&current.source_field_id)
            .and_then(|l| l.filter.as_ref())
            .filter(|r| r.target_field_id == parent_rule.target_field_id)
            .ok_or("目标表的上级关联需要来源表配置对应的级联")?;
        rule = Some(LinkFilter {
            source_field_id: source_rule.source_field_id,
            target_field_id: parent_rule.source_field_id,
        });
    }
    Ok(path)
}

fn creation_data(
    id: Uuid,
    name: &str,
    links: &LinkImports,
    target: &TableSchema,
    resolved: &BTreeMap<Uuid, Vec<Uuid>>,
) -> Result<Value, String> {
    let link = &links[&id];
    let primary = target.primary().ok_or("关联目标表没有主字段")?;
    if primary.ty == FieldType::AutoNumber {
        return Err("自动编号由系统生成，无法按指定编号新增".into());
    }
    if link.scope.no_rows {
        return Err("没有关联目标表的新增权限".into());
    }
    let mut data = Map::new();
    data.insert(primary.id.to_string(), json!(name));
    for (source, field) in creation_path(id, links, target)? {
        let parents = resolved
            .get(&source)
            .filter(|v| !v.is_empty())
            .ok_or("请先填写上级关联")?;
        data.insert(field.id.to_string(), json!(parents));
    }
    let data = Value::Object(data);
    link.scope.check_write(&data).map_err(|e| e.message)?;
    Ok(data)
}

/// 预览关联，使用临时 ID 表示尚未写入的上级记录。
pub(super) async fn preview(
    pools: &Pools,
    links: &LinkImports,
    patch: &mut Value,
    mut resolved: BTreeMap<Uuid, Vec<Uuid>>,
    create_missing: bool,
    tz: Tz,
) -> Result<Vec<PlannedLink>, AppError> {
    let invalid = |message| AppError::new(ErrorCode::ValidationFailed, message);
    let mut order = Vec::new();
    let mut done = HashSet::new();
    for id in links.keys() {
        visit(*id, links, &mut HashSet::new(), &mut done, &mut order)
            .map_err(|(_, reason)| invalid(reason))?;
    }
    let mut planned = Vec::new();
    for id in order {
        let raw = patch
            .get(id.to_string())
            .and_then(Value::as_str)
            .unwrap_or_default();
        if raw.is_empty() {
            continue;
        }
        let link = &links[&id];
        let parents = match &link.filter {
            Some(rule) => Some(
                resolved
                    .get(&rule.source_field_id)
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| invalid("请先填写上级关联".into()))?,
            ),
            None => None,
        };
        let names = Names::parse(raw, link.multiple).map_err(invalid)?;
        let found = candidates(&pools.data, link, names.candidates(), tz).await?;
        let mut result = Vec::new();
        for name in names
            .choose(|name| !hits(&found, name, parents.map(Vec::as_slice)).is_empty())
            .map_err(invalid)?
        {
            let hits = hits(&found, name, parents.map(Vec::as_slice));
            let hit = match hits.as_slice() {
                [hit] => hit.id,
                [] if !create_missing => {
                    return Err(invalid(format!("找不到符合条件的关联记录：{name}")));
                }
                [] => {
                    let data =
                        creation_data(id, name, links, &link.target, &resolved).map_err(invalid)?;
                    normalize_write(&link.target, &data, None)?;
                    planned.push(PlannedLink {
                        field_id: id,
                        target_table_id: link.target.table_id,
                        name: name.to_string(),
                    });
                    mt_core::new_id()
                }
                _ => return Err(invalid(format!("关联名称不唯一：{name}"))),
            };
            if !result.contains(&hit) {
                result.push(hit);
            }
        }
        resolved.insert(id, result);
    }
    write_resolved(patch, resolved);
    Ok(planned)
}

/// 未更新的上级只参与筛选，不能作为补丁的一部分写回。
fn write_resolved(patch: &mut Value, resolved: BTreeMap<Uuid, Vec<Uuid>>) {
    for (id, ids) in resolved {
        if let Some(value) = patch.get_mut(id.to_string()) {
            *value = json!(ids);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn resolve_creating(
    tx: &mut Transaction<'_, Postgres>,
    links: &LinkImports,
    schemas: &BTreeMap<Uuid, TableSchema>,
    patch: &mut Value,
    mut resolved: BTreeMap<Uuid, Vec<Uuid>>,
    preview: Option<(&Value, &[PlannedLink])>,
    ctx: &WriteCtx,
    tz: Tz,
) -> Result<i64, (Uuid, String)> {
    let mut order = Vec::new();
    let mut done = HashSet::new();
    for id in links.keys() {
        visit(*id, links, &mut HashSet::new(), &mut done, &mut order)?;
    }
    let planned: HashSet<_> = preview
        .into_iter()
        .flat_map(|(_, links)| links.iter().map(|p| (p.field_id, p.name.as_str())))
        .collect();
    let mut created = 0;
    for id in order {
        let raw = patch
            .get(id.to_string())
            .and_then(Value::as_str)
            .unwrap_or_default();
        if raw.is_empty() {
            continue;
        }
        let link = links
            .get(&id)
            .ok_or_else(|| (id, "请先导入上级关联字段".into()))?;
        if let Some(rule) = &link.filter
            && resolved
                .get(&rule.source_field_id)
                .is_none_or(Vec::is_empty)
        {
            return Err((id, "请先填写上级关联".into()));
        }
        let names = Names::parse(raw, link.multiple).map_err(|e| (id, e))?;
        let found = candidates(&mut **tx, link, names.candidates(), tz)
            .await
            .map_err(|e| (id, e.message))?;
        let parents = link
            .filter
            .as_ref()
            .and_then(|r| resolved.get(&r.source_field_id));
        let chosen = names
            .choose(|name| !hits(&found, name, parents.map(Vec::as_slice)).is_empty())
            .map_err(|e| (id, e))?;
        // 同名记录换了 ID、改名、移到别的上级或分隔方式变化都要重新核对。
        // 只有预览时缺失的名称可以接受前面行刚创建的 ID。
        let expected = preview.map(|(data, _)| ids(data.get(id.to_string())));
        let changed = || (id, "关联匹配结果已变化，请重新核对".to_owned());
        if expected.as_ref().is_some_and(|v| v.len() != chosen.len()) {
            return Err(changed());
        }
        let mut result = Vec::new();
        for (i, name) in chosen.into_iter().enumerate() {
            let hits = hits(&found, name, parents.map(Vec::as_slice));
            if let Some(expected) = &expected
                && !planned.contains(&(id, name))
                && !matches!(hits.as_slice(), [hit] if hit.id == expected[i])
            {
                return Err(changed());
            }
            let hit = match hits.as_slice() {
                [hit] => hit.id,
                [] => {
                    let schema = schemas
                        .get(&link.target.table_id)
                        .ok_or_else(|| (id, "关联目标表不存在".into()))?;
                    let data =
                        creation_data(id, name, links, schema, &resolved).map_err(|e| (id, e))?;
                    let keyed = normalize_write(schema, &data, None)
                        .map_err(|e| (id, format!("关联记录新增失败：{}", e.message)))?;
                    let record = crate::records::insert_tx(tx, schema, ctx, keyed)
                        .await
                        .map_err(|e| (id, format!("关联记录新增失败：{}", e.message)))?;
                    if !link.scope.is_all()
                        && !candidates(&mut **tx, link, BTreeSet::from([name.to_owned()]), tz)
                            .await
                            .map_err(|e| (id, e.message))?
                            .get(name)
                            .is_some_and(|items| items.iter().any(|c| c.id == record.id))
                    {
                        return Err((id, "新增记录不在可读取的权限范围内".into()));
                    }
                    created += 1;
                    record.id
                }
                _ => return Err((id, format!("关联名称不唯一：{name}"))),
            };
            if !result.contains(&hit) {
                result.push(hit);
            }
        }
        resolved.insert(id, result);
    }
    write_resolved(patch, resolved);
    Ok(created)
}
