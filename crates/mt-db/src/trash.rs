//! 回收站（合同 API-M5 §4）：列表、恢复、彻底删除、到期清理。
//!
//! 所有删除本来就是软删；这里只做三件事——把它们按「删的时间倒序」列出来、把 `deleted_at`
//! 清掉恢复（连带给它陪葬的孩子）、到期后按「记录 → 字段 → 视图 → 表 → Base」的顺序物理删除。
//! 表被删时记录并没有打标：它们算这张表的孩子（恢复表就回来，彻底删表时一起清）。
use chrono::{DateTime, Utc};
use mt_core::error::{AppError, ErrorCode};
use mt_core::live::Entity;
use mt_core::record::TableSchema;
use mt_core::trash::{
    Restored, RestoredItem, TrashChildren, TrashItem, TrashKind, TrashQuery, decode_cursor,
    encode_cursor, restored_name,
};
use mt_core::webhook::display_text;
use mt_storage::Storage;
use sqlx::postgres::{PgPool, PgRow};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::audit;
use crate::bootstrap::{Actor, DEFAULT_WORKSPACE_ID};
use crate::error::{db_error, not_found};
use crate::live;

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashList {
    pub items: Vec<TrashItem>,
    pub page: Page,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub limit: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

fn not_in_trash(kind: TrashKind) -> AppError {
    not_found(kind.label())
}

fn conflict(child: TrashKind, parent: &str) -> AppError {
    AppError::new(
        ErrorCode::RestoreConflict,
        format!("{}还在回收站里，先恢复它所在的{}", child.label(), parent),
    )
}

/// 恢复时用的身份：算在恢复人头上。
fn actor_of(user_id: Uuid) -> Actor {
    Actor {
        workspace_id: DEFAULT_WORKSPACE_ID,
        user_id,
        kind: mt_core::history::ActorKind::User,
    }
}

// ───────────── 列表 ─────────────

/// 一类东西的 SELECT：列统一成 (kind, id, name, base_id, table_id, deleted_at, deleted_by, deleter_name)。
/// `n` 是绑定参数的计数器（scope 一个，有游标再加两个）。
fn branch(kind: TrashKind, n: &mut usize, cursor: bool) -> String {
    *n += 1;
    let scope = format!("${n}");
    let cur = if cursor {
        let at = {
            *n += 1;
            *n
        };
        let id = {
            *n += 1;
            *n
        };
        format!(" AND (x.deleted_at, x.id) < (${at}, ${id})")
    } else {
        String::new()
    };
    let user_join = "LEFT JOIN mt_meta.app_user u ON u.id = x.deleted_by";
    match kind {
        TrashKind::Base => format!(
            "SELECT 'base'::text AS kind, x.id, x.name, x.id AS base_id, NULL::uuid AS table_id, \
                    x.deleted_at, x.deleted_by, u.name AS deleter_name \
             FROM mt_meta.base x {user_join} \
             WHERE x.deleted_at IS NOT NULL AND x.workspace_id = {scope}{cur}"
        ),
        TrashKind::Table => format!(
            "SELECT 'table'::text AS kind, x.id, x.name, x.base_id, x.id AS table_id, \
                    x.deleted_at, x.deleted_by, u.name AS deleter_name \
             FROM mt_meta.table_def x {user_join} \
             WHERE x.deleted_at IS NOT NULL AND x.base_id = {scope}{cur}"
        ),
        TrashKind::Field => format!(
            "SELECT 'field'::text AS kind, x.id, x.name, t.base_id, x.table_id, \
                    x.deleted_at, x.deleted_by, u.name AS deleter_name \
             FROM mt_meta.field x \
             JOIN mt_meta.table_def t ON t.id = x.table_id AND t.deleted_at IS NULL \
             {user_join} \
             WHERE x.deleted_at IS NOT NULL AND t.base_id = {scope}{cur}"
        ),
        TrashKind::View => format!(
            "SELECT 'view'::text AS kind, x.id, x.name, t.base_id, x.table_id, \
                    x.deleted_at, x.deleted_by, u.name AS deleter_name \
             FROM mt_meta.view_def x \
             JOIN mt_meta.table_def t ON t.id = x.table_id AND t.deleted_at IS NULL \
             {user_join} \
             WHERE x.deleted_at IS NOT NULL AND t.base_id = {scope}{cur}"
        ),
        TrashKind::Record => format!(
            "SELECT 'record'::text AS kind, x.id, NULL::text AS name, t.base_id, x.table_id, \
                    x.deleted_at, x.deleted_by, u.name AS deleter_name \
             FROM mt_data.record x \
             JOIN mt_meta.table_def t ON t.id = x.table_id AND t.deleted_at IS NULL \
             {user_join} \
             WHERE x.deleted_at IS NOT NULL AND t.base_id = {scope}{cur}"
        ),
    }
}

/// 回收站列表。不带 baseId = 工作台的回收站（只有被删的 Base）。
pub async fn list(
    pools: &crate::Pools,
    q: &TrashQuery,
    retention_days: i64,
) -> Result<TrashList, AppError> {
    // 工作台的回收站只有 Base；Base 的回收站没有 Base。要一个在这里不出现的类型 = 空列表
    let kinds: Vec<TrashKind> = match (q.base_id, q.kind) {
        (None, None | Some(TrashKind::Base)) => vec![TrashKind::Base],
        (None, Some(_)) => vec![],
        (Some(_), Some(TrashKind::Base)) => vec![],
        (Some(_), Some(k)) => vec![k],
        (Some(_), None) => vec![
            TrashKind::Table,
            TrashKind::Field,
            TrashKind::View,
            TrashKind::Record,
        ],
    };
    let cursor = q.cursor.as_deref().and_then(decode_cursor);
    let mut n = 0usize;
    let union: String = kinds
        .iter()
        .map(|k| branch(*k, &mut n, cursor.is_some()))
        .collect::<Vec<_>>()
        .join(" UNION ALL ");
    let limit = q.limit();
    if kinds.is_empty() {
        return Ok(TrashList {
            items: Vec::new(),
            page: Page {
                limit,
                next_cursor: None,
            },
        });
    }
    n += 1;
    let sql = format!("SELECT * FROM ({union}) x ORDER BY x.deleted_at DESC, x.id DESC LIMIT ${n}");
    let mut query = sqlx::query(&sql);
    let scope = q.base_id.unwrap_or(DEFAULT_WORKSPACE_ID);
    for _ in &kinds {
        query = query.bind(scope);
        if let Some((ms, id)) = cursor {
            query = query
                .bind(DateTime::<Utc>::from_timestamp_millis(ms).unwrap_or_else(Utc::now))
                .bind(id);
        }
    }
    let rows: Vec<PgRow> = query
        .bind(limit as i64 + 1)
        .fetch_all(&pools.meta)
        .await
        .map_err(db_error)?;
    let has_more = rows.len() as u64 > limit;
    let rows: Vec<PgRow> = rows.into_iter().take(limit as usize).collect();
    let last = rows.last().map(|r| {
        (
            r.try_get::<DateTime<Utc>, _>("deleted_at")
                .unwrap_or_else(|_| Utc::now()),
            r.try_get::<Uuid, _>("id").unwrap_or_default(),
        )
    });
    let items = decorate(pools, rows, retention_days).await?;
    Ok(TrashList {
        items,
        page: Page {
            limit,
            next_cursor: if has_more {
                last.map(|(at, id)| encode_cursor(at, id))
            } else {
                None
            },
        },
    })
}

/// 补上记录的名字（主字段的值）与表 / Base 的孩子数。
async fn decorate(
    pools: &crate::Pools,
    rows: Vec<PgRow>,
    retention_days: i64,
) -> Result<Vec<TrashItem>, AppError> {
    let mut items = Vec::with_capacity(rows.len());
    // 记录的名字：按表分组，一张表只读一次 schema
    let mut schemas: std::collections::HashMap<Uuid, TableSchema> = Default::default();
    for r in rows {
        let kind = TrashKind::parse(&r.try_get::<String, _>("kind").map_err(db_error)?)
            .ok_or_else(|| AppError::internal("回收站里有个不认识的类型"))?;
        let id: Uuid = r.try_get("id").map_err(db_error)?;
        let base_id: Uuid = r.try_get("base_id").map_err(db_error)?;
        let table_id: Option<Uuid> = r.try_get("table_id").map_err(db_error)?;
        let deleted_at: DateTime<Utc> = r.try_get("deleted_at").map_err(db_error)?;
        let deleted_by: Option<Uuid> = r.try_get("deleted_by").map_err(db_error)?;
        let deleter_name: Option<String> = r.try_get("deleter_name").map_err(db_error)?;
        let name: Option<String> = r.try_get("name").map_err(db_error)?;
        let name = if kind == TrashKind::Record {
            let table_id = table_id.ok_or_else(|| AppError::internal("回收站里的记录没有表"))?;
            if let std::collections::hash_map::Entry::Vacant(e) = schemas.entry(table_id) {
                let schema = crate::tables::load_schema(&pools.meta, table_id).await?;
                e.insert(schema);
            }
            let schema = &schemas[&table_id];
            Some(record_title(&pools.meta, schema, id).await?)
        } else {
            name
        };
        let children = if matches!(kind, TrashKind::Table | TrashKind::Base) {
            Some(children_of(&pools.meta, kind, id).await?)
        } else {
            None
        };
        items.push(TrashItem {
            kind,
            id,
            name: name.unwrap_or_else(|| String::from("（未命名）")),
            base_id,
            table_id,
            deleted_at,
            deleted_by: deleted_by.map(|uid| mt_core::history::ActorRef {
                id: Some(uid),
                kind: mt_core::history::ActorKind::User,
                name: deleter_name.clone(),
            }),
            expires_at: deleted_at + chrono::Duration::days(retention_days),
            children,
        });
    }
    Ok(items)
}

/// 表 / Base 在回收站里带着的孩子数（记录 = 删表时还活着的那些；字段、视图 = 跟着一起删的）。
async fn children_of(meta: &PgPool, kind: TrashKind, id: Uuid) -> Result<TrashChildren, AppError> {
    let (tables, table_scope): (Option<i64>, String) = match kind {
        TrashKind::Base => {
            let n: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM mt_meta.table_def WHERE base_id = $1 AND deleted_at IS NOT NULL",
            )
            .bind(id)
            .fetch_one(meta)
            .await
            .map_err(db_error)?;
            (
                Some(n),
                "SELECT id FROM mt_meta.table_def WHERE base_id = $1".to_string(),
            )
        }
        _ => (None, "SELECT $1::uuid".to_string()),
    };
    async fn count(meta: &PgPool, sql: String, id: Uuid) -> Result<i64, AppError> {
        sqlx::query_scalar(&sql)
            .bind(id)
            .fetch_one(meta)
            .await
            .map_err(db_error)
    }
    let records = count(meta, format!("SELECT COUNT(*) FROM mt_data.record WHERE deleted_at IS NULL AND table_id IN ({table_scope})"), id).await?;
    let fields = count(meta, format!("SELECT COUNT(*) FROM mt_meta.field WHERE deleted_at IS NOT NULL AND table_id IN ({table_scope})"), id).await?;
    let views = count(meta, format!("SELECT COUNT(*) FROM mt_meta.view_def WHERE deleted_at IS NOT NULL AND table_id IN ({table_scope})"), id).await?;
    Ok(TrashChildren {
        tables,
        records,
        fields,
        views,
    })
}

// ───────────── 恢复 ─────────────

/// 这张表还在不在、在不在回收站里：None = 没有这行；Some(None) = 活着；Some(Some(at)) = 在回收站里。
async fn table_state(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
) -> Result<Option<Option<DateTime<Utc>>>, AppError> {
    let row: Option<(Option<DateTime<Utc>>,)> =
        sqlx::query_as("SELECT deleted_at FROM mt_meta.table_def WHERE id = $1")
            .bind(table_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_error)?;
    Ok(row.map(|r| r.0))
}

async fn base_state(
    tx: &mut Transaction<'_, Postgres>,
    base_id: Uuid,
) -> Result<Option<Option<DateTime<Utc>>>, AppError> {
    let row: Option<(Option<DateTime<Utc>>,)> =
        sqlx::query_as("SELECT deleted_at FROM mt_meta.base WHERE id = $1")
            .bind(base_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_error)?;
    Ok(row.map(|r| r.0))
}

/// 记录在回收站里的名字 = 主字段的值。存储的键是字段的短键（field.key）；取 jsonb 是为了让数字还是数字。
async fn record_title(meta: &PgPool, schema: &TableSchema, id: Uuid) -> Result<String, AppError> {
    let primary = schema
        .primary()
        .ok_or_else(|| AppError::internal("这张表没有主字段"))?;
    let raw: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT data->$1 FROM mt_data.record WHERE id = $2")
            .bind(primary.key.clone())
            .bind(id)
            .fetch_one(meta)
            .await
            .map_err(db_error)?;
    Ok(match raw {
        None | Some(serde_json::Value::Null) => String::from("（无标题）"),
        Some(v) => display_text(Some(primary), &v),
    })
}

/// 恢复历史数据不能绕过当前必填、格式、单值和字段类型约束。只校验仍存在的原值列，
/// 保留自动编号和其他系统值，也不为历史记录补用后来设置的默认值。
pub(crate) fn validate_restored(
    schema: &TableSchema,
    data: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), AppError> {
    mt_core::record::check_required(schema, data)?;
    mt_core::record::check_size(data)?;
    for field in schema.fields.iter().filter(|f| !f.ty.is_read_only()) {
        let Some(value) = data.get(&field.key) else {
            continue;
        };
        let normalized =
            mt_core::field::normalize_value(field.ty, &field.options, value.clone())
                .map_err(|reason| mt_core::field::invalid(&format!("data.{}", field.id), reason))?;
        if field.is_required && normalized.is_none() {
            return Err(
                AppError::new(ErrorCode::RequiredNullValues, "必填字段不能为空").with_details(
                    serde_json::json!({"fieldIds":[field.id],"field":format!("data.{}",field.id)}),
                ),
            );
        }
        if field.invalidated && normalized.is_some() {
            return Err(AppError::new(ErrorCode::FieldInvalidated, "关联目标已失效")
                .with_details(serde_json::json!({"fieldId":field.id})));
        }
    }
    Ok(())
}

/// 普通回收站恢复遵守 D4，入边已在删除时摘除，出边也不能复活。撤销另走历史回放。
async fn restore_record(pools: &crate::Pools, id: Uuid, by: Actor) -> Result<Restored, AppError> {
    let (_ctx, mut tx) = crate::records::begin(&pools.data, by).await?;
    let row: Option<(Uuid, serde_json::Value)> = sqlx::query_as(
        "SELECT table_id, data FROM mt_data.record WHERE id = $1 AND deleted_at IS NOT NULL FOR UPDATE",
    )
    .bind(id).fetch_optional(&mut *tx).await.map_err(db_error)?;
    let Some((table_id, mut data)) = row else {
        return Err(not_in_trash(TrashKind::Record));
    };
    if !matches!(table_state(&mut tx, table_id).await?, Some(None)) {
        return Err(conflict(TrashKind::Record, "表"));
    }
    let schema = crate::tables::lock_write_schema(&mut tx, table_id).await?;
    let keyed = data
        .as_object_mut()
        .ok_or_else(|| AppError::internal("记录数据无效"))?;
    // 同时清除已删除关联列的旧值，避免日后按另一顺序恢复字段时带回悬空链接。
    for key in sqlx::query_scalar::<_, String>(
        "SELECT key FROM mt_meta.field WHERE table_id=$1 AND type='link'",
    )
    .bind(table_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?
    {
        keyed.remove(&key);
    }
    validate_restored(&schema, keyed).map_err(|e| {
        AppError::new(
            ErrorCode::RestoreConflict,
            format!("记录与当前字段约束冲突，不能恢复：{}", e.message),
        )
        .with_details(e.details.unwrap_or_default())
    })?;
    let primary = schema
        .primary()
        .ok_or_else(|| AppError::internal("这张表没有主字段"))?;
    let name = keyed
        .get(&primary.key)
        .filter(|v| !v.is_null())
        .map_or_else(
            || "（无标题）".to_owned(),
            |v| display_text(Some(primary), v),
        );
    sqlx::query(
        "UPDATE mt_data.record
         SET deleted_at = NULL, deleted_by = NULL, version = version + 1, updated_by = $2, updated_at = now(), data=$3
         WHERE id = $1",
    )
    .bind(id).bind(by.user_id).bind(&data).execute(&mut *tx).await.map_err(|e|{
        let error=db_error(e);
        if error.code==ErrorCode::DuplicateValue {
            AppError::new(ErrorCode::RestoreConflict, "恢复会与现有记录的唯一值冲突")
        } else { error }
    })?;
    tx.commit().await.map_err(db_error)?;
    Ok(Restored {
        kind: TrashKind::Record,
        id,
        name,
        restored: Vec::new(),
    })
}

/// 只有两端仍表示同一组关系时才恢复双向镜像。否则保留删除期间的用户编辑，
/// 将恢复列与已降级的对端一样作为独立的单向关联。
async fn restore_link_field(
    tx: &mut Transaction<'_, Postgres>,
    field: &mt_core::field::FieldDef,
) -> Result<(), AppError> {
    let Some((target, bidirectional, reverse)) = field.link_options() else {
        return Ok(());
    };
    // 关联字段在回收站期间，目标记录可能已经删除；保留仍存活记录和原排序。
    sqlx::query(
        "WITH cleaned AS (
            SELECT src.id, jsonb_agg(j.item ORDER BY j.ord) FILTER (WHERE dst.id IS NOT NULL) AS links
            FROM mt_data.record src
            CROSS JOIN LATERAL jsonb_array_elements(src.data->$2::text) WITH ORDINALITY j(item,ord)
            LEFT JOIN mt_data.record dst ON dst.id=(j.item#>>'{}')::uuid AND dst.table_id=$3 AND dst.deleted_at IS NULL
            WHERE src.table_id=$1 AND src.deleted_at IS NULL AND src.data ? $2
            GROUP BY src.id HAVING count(dst.id)<count(*)
         ) UPDATE mt_data.record r SET data=CASE WHEN c.links IS NULL THEN r.data-$2::text
            ELSE jsonb_set(r.data, ARRAY[$2::text], c.links) END
           FROM cleaned c WHERE r.id=c.id"
    ).bind(field.table_id).bind(&field.key).bind(target).execute(&mut **tx).await.map_err(db_error)?;
    let (true, Some(reverse)) = (bidirectional, reverse) else {
        return Ok(());
    };
    let peer: Option<String> = sqlx::query_scalar(
        "SELECT key FROM mt_meta.field WHERE id=$1 AND table_id=$2 AND deleted_at IS NULL
         AND type='link' AND options->>'tableId'=$3 AND options->>'bidirectional'='false'
         AND options->>'reverseFieldId' IS NULL FOR UPDATE",
    )
    .bind(reverse)
    .bind(target)
    .bind(field.table_id.to_string())
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    let same =
        if let Some(peer) = peer {
            sqlx::query_scalar::<_,bool>(
            "WITH a AS (SELECT id AS src, jsonb_array_elements_text(data->$1::text)::uuid AS dst
                         FROM mt_data.record WHERE table_id=$2 AND deleted_at IS NULL),
                  b AS (SELECT jsonb_array_elements_text(data->$3::text)::uuid AS src, id AS dst
                         FROM mt_data.record WHERE table_id=$4 AND deleted_at IS NULL)
             SELECT NOT EXISTS((TABLE a EXCEPT TABLE b) UNION ALL (TABLE b EXCEPT TABLE a))"
        ).bind(&field.key).bind(field.table_id).bind(peer).bind(target)
        .fetch_one(&mut **tx).await.map_err(db_error)?
        } else {
            false
        };
    let (id, reverse_id) = if same {
        (reverse, Some(field.id))
    } else {
        (field.id, None)
    };
    sqlx::query(
        "UPDATE mt_meta.field SET options=options || $2::jsonb, updated_at=now() WHERE id=$1",
    )
    .bind(id)
    .bind(serde_json::json!({"bidirectional":same,"reverseFieldId":reverse_id}))
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// 某个父亲下还活着的孩子的名字（重名时恢复出来的要改名）。
async fn live_names(
    tx: &mut Transaction<'_, Postgres>,
    from: &'static str,
    parent_column: &'static str,
    parent_id: Uuid,
) -> Result<Vec<String>, AppError> {
    let rows: Vec<(String,)> = sqlx::query_as(&format!(
        "SELECT name FROM {from} WHERE {parent_column} = $1 AND deleted_at IS NULL"
    ))
    .bind(parent_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(rows.into_iter().map(|r| r.0).collect())
}

/// 表恢复时连带孩子：删表那一刻跟着软删的字段 / 视图 / Webhook / 自动化（更早单独删的留在回收站里）。
async fn restore_table_children(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
    at: DateTime<Utc>,
    restored: &mut Vec<RestoredItem>,
) -> Result<(), AppError> {
    for (kind, from) in [
        (TrashKind::Field, "mt_meta.field"),
        (TrashKind::View, "mt_meta.view_def"),
    ] {
        let ids: Vec<(Uuid,)> = sqlx::query_as(&format!(
            "UPDATE {from} SET deleted_at = NULL, deleted_by = NULL, updated_at = now()
             WHERE table_id = $1 AND deleted_at IS NOT NULL AND deleted_at >= $2 RETURNING id"
        ))
        .bind(table_id)
        .bind(at)
        .fetch_all(&mut **tx)
        .await
        .map_err(db_error)?;
        restored.extend(ids.into_iter().map(|(id,)| RestoredItem { kind, id }));
    }
    // Webhook 与自动化不在回收站里单列，恢复结果里也不列；发布着的自动化恢复后会继续跑
    for from in ["mt_meta.webhook", "mt_meta.automation"] {
        sqlx::query(&format!(
            "UPDATE {from} SET deleted_at = NULL, updated_at = now()
             WHERE table_id = $1 AND deleted_at IS NOT NULL AND deleted_at >= $2"
        ))
        .bind(table_id)
        .bind(at)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    }
    Ok(())
}

/// 恢复一个元数据（字段 / 视图 / 表 / Base）：原 id 原位置，重名改叫「xxx (恢复)」，连带孩子。
async fn restore_meta(
    pools: &crate::Pools,
    kind: TrashKind,
    id: Uuid,
    by: Actor,
) -> Result<Restored, AppError> {
    let mut tx = pools.meta.begin().await.map_err(db_error)?;
    let mut restored = Vec::new();
    let name = match kind {
        TrashKind::Record => unreachable!("记录走 restore_record"),
        TrashKind::Field => {
            let row: crate::tables::FieldRow = sqlx::query_as(
                "SELECT id,table_id,key,name,type AS field_type,options,is_primary,is_required,is_unique,
                        default_value,description,position,created_at,updated_at
                 FROM mt_meta.field WHERE id=$1 AND deleted_at IS NOT NULL FOR UPDATE"
            ).bind(id).fetch_optional(&mut *tx).await.map_err(db_error)?.ok_or_else(||not_in_trash(kind))?;
            let field = row.to_def()?;
            let table_id = field.table_id;
            let original = row.name;
            if sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM mt_meta.table_def WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
            )
            .bind(table_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .is_none()
            {
                return Err(conflict(kind, "表"));
            }
            if field.ty == mt_core::field::FieldType::AutoNumber {
                crate::tables::ensure_auto_number_available(&mut tx, table_id)
                    .await
                    .map_err(|e| {
                        if e.code == ErrorCode::ValidationFailed {
                            AppError::new(ErrorCode::RestoreConflict, e.message)
                        } else {
                            e
                        }
                    })?;
            }
            if field.ty.is_link() {
                crate::capture::set_write_context(
                    &mut tx,
                    &crate::capture::WriteCtx::from(by).cascade(),
                )
                .await?;
                restore_link_field(&mut tx, &field).await?;
            }
            crate::tables::check_required_field(&mut tx, &field).await?;
            let taken = live_names(&mut tx, "mt_meta.field", "table_id", table_id).await?;
            let name = if taken.iter().any(|t| t == &original) {
                restored_name(&original, &taken)
            } else {
                original
            };
            sqlx::query(
                "UPDATE mt_meta.field SET deleted_at = NULL, deleted_by = NULL, name = $2, updated_at = now()
                 WHERE id = $1",
            )
            .bind(id)
            .bind(&name)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            name
        }
        TrashKind::View => {
            let row: Option<(Uuid, String)> = sqlx::query_as(
                "SELECT table_id, name FROM mt_meta.view_def WHERE id = $1 AND deleted_at IS NOT NULL FOR UPDATE",
            )
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
            let Some((table_id, original)) = row else {
                return Err(not_in_trash(kind));
            };
            if !matches!(table_state(&mut tx, table_id).await?, Some(None)) {
                return Err(conflict(kind, "表"));
            }
            let taken = live_names(&mut tx, "mt_meta.view_def", "table_id", table_id).await?;
            let name = if taken.iter().any(|t| t == &original) {
                restored_name(&original, &taken)
            } else {
                original
            };
            sqlx::query(
                "UPDATE mt_meta.view_def SET deleted_at = NULL, deleted_by = NULL, name = $2, updated_at = now()
                 WHERE id = $1",
            )
            .bind(id)
            .bind(&name)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            name
        }
        TrashKind::Table => {
            let row: Option<(Uuid, String, DateTime<Utc>)> = sqlx::query_as(
                "SELECT base_id, name, deleted_at FROM mt_meta.table_def
                 WHERE id = $1 AND deleted_at IS NOT NULL FOR UPDATE",
            )
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
            let Some((base_id, original, at)) = row else {
                return Err(not_in_trash(kind));
            };
            if !matches!(base_state(&mut tx, base_id).await?, Some(None)) {
                return Err(conflict(kind, "数据空间"));
            }
            let taken = live_names(&mut tx, "mt_meta.table_def", "base_id", base_id).await?;
            let name = if taken.iter().any(|t| t == &original) {
                restored_name(&original, &taken)
            } else {
                original
            };
            sqlx::query(
                "UPDATE mt_meta.table_def SET deleted_at = NULL, deleted_by = NULL, name = $2, updated_at = now()
                 WHERE id = $1",
            )
            .bind(id)
            .bind(&name)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            restore_table_children(&mut tx, id, at, &mut restored).await?;
            name
        }
        TrashKind::Base => {
            let row: Option<(String, DateTime<Utc>)> = sqlx::query_as(
                "SELECT name, deleted_at FROM mt_meta.base WHERE id = $1 AND deleted_at IS NOT NULL FOR UPDATE",
            )
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
            let Some((original, at)) = row else {
                return Err(not_in_trash(kind));
            };
            let taken: Vec<(String,)> = sqlx::query_as(
                "SELECT name FROM mt_meta.base WHERE workspace_id = $1 AND deleted_at IS NULL",
            )
            .bind(DEFAULT_WORKSPACE_ID)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?;
            let taken: Vec<String> = taken.into_iter().map(|r| r.0).collect();
            let name = if taken.iter().any(|t| t == &original) {
                restored_name(&original, &taken)
            } else {
                original
            };
            sqlx::query(
                "UPDATE mt_meta.base SET deleted_at = NULL, deleted_by = NULL, name = $2, updated_at = now()
                 WHERE id = $1",
            )
            .bind(id)
            .bind(&name)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            // 删 Base 那一刻跟着走的表（它们再带自己的孩子）、仪表盘与组件、Base 级的自动化
            let tables: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
                "SELECT id, deleted_at FROM mt_meta.table_def
                 WHERE base_id = $1 AND deleted_at IS NOT NULL AND deleted_at >= $2 ORDER BY position",
            )
            .bind(id)
            .bind(at)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?;
            for (table_id, table_at) in tables {
                sqlx::query(
                    "UPDATE mt_meta.table_def SET deleted_at = NULL, deleted_by = NULL, updated_at = now() WHERE id = $1",
                )
                .bind(table_id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
                restore_table_children(&mut tx, table_id, table_at, &mut restored).await?;
                restored.push(RestoredItem {
                    kind: TrashKind::Table,
                    id: table_id,
                });
            }
            sqlx::query(
                "UPDATE mt_meta.dashboard_widget SET deleted_at = NULL, updated_at = now()
                 WHERE deleted_at IS NOT NULL AND deleted_at >= $2
                   AND dashboard_id IN (SELECT id FROM mt_meta.dashboard WHERE base_id = $1)",
            )
            .bind(id)
            .bind(at)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            sqlx::query(
                "UPDATE mt_meta.dashboard SET deleted_at = NULL, updated_at = now()
                 WHERE base_id = $1 AND deleted_at IS NOT NULL AND deleted_at >= $2",
            )
            .bind(id)
            .bind(at)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            sqlx::query(
                "UPDATE mt_meta.automation SET deleted_at = NULL, updated_at = now()
                 WHERE base_id = $1 AND deleted_at IS NOT NULL AND deleted_at >= $2",
            )
            .bind(id)
            .bind(at)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            name
        }
    };
    crate::audit::log(
        &mut tx,
        crate::audit::entry(
            crate::audit::action::RESTORE,
            match kind {
                TrashKind::Base => crate::audit::target::BASE,
                TrashKind::Table => crate::audit::target::TABLE,
                TrashKind::Field => crate::audit::target::FIELD,
                TrashKind::View => crate::audit::target::VIEW,
                TrashKind::Record => crate::audit::target::TABLE,
            },
        )
        .of(Some(id))
        .in_meta(
            match kind {
                TrashKind::Base => "base",
                TrashKind::Table => "table",
                TrashKind::Field => "field",
                TrashKind::View => "view",
                TrashKind::Record => "record",
            },
            id,
        )
        .named(name.clone()),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    // 和「新建」一样广播：各视图照常软重取（记录的恢复由捕获触发器自己发信号）
    live::meta_changed(
        &pools.meta,
        match kind {
            TrashKind::Base => Entity::Base,
            TrashKind::Table => Entity::Table,
            TrashKind::Field => Entity::Field,
            TrashKind::View => Entity::View,
            TrashKind::Record => unreachable!("记录走 restore_record"),
        },
        "create",
        id,
        Some(by.user_id),
        by.kind,
    )
    .await;
    Ok(Restored {
        kind,
        id,
        name,
        restored,
    })
}

/// 恢复（合同 §4.2）。不在回收站里 → 404；上级还在回收站里 → 409 RESTORE_CONFLICT。
pub async fn restore(
    pools: &crate::Pools,
    kind: TrashKind,
    id: Uuid,
    user_id: Uuid,
) -> Result<Restored, AppError> {
    let by = actor_of(user_id);
    if kind == TrashKind::Record {
        restore_record(pools, id, by).await
    } else {
        restore_meta(pools, kind, id, by).await
    }
}

// ───────────── 彻底删除 ─────────────

/// 彻底删除前把要删的变更历史先入链 release（迁移 0028）：校验时算「显式释放」（灰）而不是「记录不见了」（红）。
/// `cond` 是 record_revision 上的筛选条件，参数 `$1` 绑 `ids`。
async fn release_revisions(
    tx: &mut Transaction<'_, Postgres>,
    cond: &str,
    ids: &[Uuid],
) -> Result<(), AppError> {
    let revs: Vec<Uuid> = sqlx::query_scalar(&format!(
        "SELECT id FROM mt_meta.record_revision WHERE {cond}"
    ))
    .bind(ids)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    audit::release_rows(&mut **tx, audit::Chain::RecordRevision.name(), &revs).await
}

/// 一批记录的「尾巴」：变更历史、评论（表情跟着级联）、关注、通知与去重键里的引用；挂着的文件改成孤儿。
async fn clean_records(tx: &mut Transaction<'_, Postgres>, ids: &[Uuid]) -> Result<(), AppError> {
    release_revisions(tx, "record_id = ANY($1)", ids).await?;
    for sql in [
        "DELETE FROM mt_meta.notification WHERE record_id = ANY($1::uuid[])",
        "DELETE FROM mt_meta.record_watch WHERE record_id = ANY($1::uuid[])",
        "DELETE FROM mt_meta.record_comment WHERE record_id = ANY($1::uuid[])",
        "DELETE FROM mt_meta.record_revision WHERE record_id = ANY($1::uuid[])",
        "DELETE FROM mt_meta.change_event WHERE record_id = ANY($1::uuid[])",
        "DELETE FROM mt_meta.automation_fired WHERE record_id = ANY($1::uuid[])",
        "DELETE FROM mt_meta.capture_buffer WHERE record_id = ANY($1::uuid[])",
        "UPDATE mt_meta.file SET attached_record_id = NULL WHERE attached_record_id = ANY($1::uuid[])",
        "DELETE FROM mt_data.dependency_edge WHERE from_record_id = ANY($1::uuid[]) OR to_record_id = ANY($1::uuid[])",
    ] {
        sqlx::query(sql)
            .bind(ids)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
    }
    Ok(())
}

/// 彻底删一张表（连同它的全部记录，不管删没删过）、字段、视图、Webhook、自动化、文件、仪表盘里引用它的组件。
async fn purge_table(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
    blobs: &mut Vec<String>,
    // 正在连着删整个 Base 时填它：引用都在本 Base 内部，一起消失，不算「被引用」。
    purging_base: Option<Uuid>,
) -> Result<(), AppError> {
    // 被引用的表不能彻底删（合同 API-M7 §1.3）：别处还有 link 字段指着它，彻底删了那些
    // 字段就成了永远指向空气的坏链。rollup 的引用随 M7-B 一并纳入。
    let refd: Option<Uuid> = sqlx::query_scalar(
        "SELECT f.id FROM mt_meta.field f
         JOIN mt_meta.table_def t ON t.id = f.table_id
         WHERE f.type = 'link' AND f.deleted_at IS NULL
           AND f.options->>'tableId' = $1
           AND ($2::uuid IS NULL OR t.base_id <> $2)
         LIMIT 1",
    )
    .bind(table_id.to_string())
    .bind(purging_base)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    if refd.is_some() {
        return Err(AppError::new(
            ErrorCode::TableReferenced,
            "还有关联字段指向这张表，先删掉那些关联再彻底删除",
        ));
    }
    let unique_fields: Vec<(Uuid,)> =
        sqlx::query_as("SELECT id FROM mt_meta.field WHERE table_id = $1 AND is_unique")
            .bind(table_id)
            .fetch_all(&mut **tx)
            .await
            .map_err(db_error)?;
    for (field_id,) in unique_fields {
        crate::tables::drop_unique_field_index(tx, field_id).await?;
    }
    release_revisions(tx, "table_id = ANY($1)", std::slice::from_ref(&table_id)).await?;
    let records = "SELECT id FROM mt_data.record WHERE table_id = $1";
    for sql in [
        "DELETE FROM mt_meta.notification WHERE table_id = $1 OR record_id IN (RECORDS)",
        "DELETE FROM mt_meta.record_watch WHERE table_id = $1",
        "DELETE FROM mt_meta.record_comment WHERE table_id = $1",
        "DELETE FROM mt_meta.record_revision WHERE table_id = $1",
        "DELETE FROM mt_meta.change_event WHERE table_id = $1",
        "DELETE FROM mt_meta.automation_fired WHERE record_id IN (RECORDS)",
        "DELETE FROM mt_meta.capture_buffer WHERE table_id = $1",
        "DELETE FROM mt_data.dependency_edge WHERE field_id IN (SELECT id FROM mt_meta.field WHERE table_id = $1)",
    ] {
        sqlx::query(&sql.replace("RECORDS", records))
            .bind(table_id)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
    }
    sqlx::query("DELETE FROM mt_data.record WHERE table_id = $1")
        .bind(table_id)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    // 附件：记录已经彻底没了，没有「30 天」可守——文件连内容一起删
    let files: Vec<(Option<String>,)> =
        sqlx::query_as("SELECT storage_key FROM mt_meta.file WHERE table_id = $1")
            .bind(table_id)
            .fetch_all(&mut **tx)
            .await
            .map_err(db_error)?;
    blobs.extend(files.into_iter().filter_map(|r| r.0));
    sqlx::query("DELETE FROM mt_meta.file WHERE table_id = $1")
        .bind(table_id)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    sqlx::query("DELETE FROM mt_meta.dashboard_widget WHERE source->>'tableId' = $1::text")
        .bind(table_id.to_string())
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    // 导入导出的任务日志留着，只摘掉指向这张表的引用
    sqlx::query("UPDATE mt_meta.job SET view_id = NULL WHERE view_id IN (SELECT id FROM mt_meta.view_def WHERE table_id = $1)")
        .bind(table_id)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    sqlx::query("UPDATE mt_meta.job SET table_id = NULL WHERE table_id = $1")
        .bind(table_id)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    let autos = "SELECT id FROM mt_meta.automation WHERE table_id = $1";
    for sql in [
        "DELETE FROM mt_meta.automation_fired WHERE automation_id IN (AUTOS)",
        "DELETE FROM mt_meta.automation_run WHERE automation_id IN (AUTOS)",
        "DELETE FROM mt_meta.notification WHERE automation_id IN (AUTOS)",
        "DELETE FROM mt_meta.automation WHERE table_id = $1",
    ] {
        sqlx::query(&sql.replace("AUTOS", autos))
            .bind(table_id)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
    }
    // 投递跟着 Webhook 级联删
    sqlx::query("DELETE FROM mt_meta.webhook WHERE table_id = $1")
        .bind(table_id)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    sqlx::query("DELETE FROM mt_meta.view_share WHERE view_id IN (SELECT id FROM mt_meta.view_def WHERE table_id = $1)")
        .bind(table_id)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    sqlx::query("DELETE FROM mt_meta.view_def WHERE table_id = $1")
        .bind(table_id)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    sqlx::query("DELETE FROM mt_meta.field WHERE table_id = $1")
        .bind(table_id)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    sqlx::query("DELETE FROM mt_meta.table_def WHERE id = $1")
        .bind(table_id)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

fn table_of(kind: TrashKind) -> &'static str {
    match kind {
        TrashKind::Record => "mt_data.record",
        TrashKind::Field => "mt_meta.field",
        TrashKind::View => "mt_meta.view_def",
        TrashKind::Table => "mt_meta.table_def",
        TrashKind::Base => "mt_meta.base",
    }
}

/// 与恢复操作锁同一行，等待锁释放后重新检查 deleted_at。保留物理删除前的表 ID 给实时通知。
async fn lock_trashed(
    tx: &mut Transaction<'_, Postgres>,
    kind: TrashKind,
    id: Uuid,
) -> Result<Option<Uuid>, AppError> {
    let table = table_of(kind);
    let table_id = match kind {
        TrashKind::Base => "NULL::uuid",
        TrashKind::Table => "id",
        _ => "table_id",
    };
    sqlx::query_scalar(&format!(
        "SELECT {table_id} FROM {table} WHERE id = $1 AND deleted_at IS NOT NULL FOR UPDATE"
    ))
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| not_in_trash(kind))
}

/// 彻底删除（合同 §4.3）：只能对已经在回收站里的东西做；文件内容在提交后删（删失败只记日志，不留悬空引用）。
pub async fn purge(
    pools: &crate::Pools,
    storage: &dyn Storage,
    kind: TrashKind,
    id: Uuid,
) -> Result<(), AppError> {
    let mut tx = pools.meta.begin().await.map_err(db_error)?;
    let table_id = lock_trashed(&mut tx, kind, id).await?;
    // 名字删完就查不到了：先取出来给操作日志用
    let (meta_base, meta_name) = crate::audit::meta_of(
        &mut tx,
        match kind {
            TrashKind::Base => "base",
            TrashKind::Table => "table",
            TrashKind::Field => "field",
            TrashKind::View => "view",
            TrashKind::Record => "record",
        },
        id,
    )
    .await?;
    let mut blobs = Vec::new();
    match kind {
        TrashKind::Record => {
            clean_records(&mut tx, &[id]).await?;
            sqlx::query("DELETE FROM mt_data.record WHERE id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        TrashKind::Field => {
            // 记录里这个键的值留着不清（没人读得到，清一遍全表不划算）
            crate::tables::drop_unique_field_index(&mut tx, id).await?;
            sqlx::query("DELETE FROM mt_meta.field WHERE id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        TrashKind::View => {
            sqlx::query("UPDATE mt_meta.job SET view_id = NULL WHERE view_id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            sqlx::query("DELETE FROM mt_meta.view_share WHERE view_id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            sqlx::query("DELETE FROM mt_meta.view_def WHERE id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        TrashKind::Table => purge_table(&mut tx, id, &mut blobs, None).await?,
        TrashKind::Base => {
            let tables: Vec<(Uuid,)> =
                sqlx::query_as("SELECT id FROM mt_meta.table_def WHERE base_id = $1")
                    .bind(id)
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(db_error)?;
            for (table_id,) in tables {
                purge_table(&mut tx, table_id, &mut blobs, Some(id)).await?;
            }
            sqlx::query("DELETE FROM mt_meta.dashboard_widget WHERE dashboard_id IN (SELECT id FROM mt_meta.dashboard WHERE base_id = $1)")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            sqlx::query("DELETE FROM mt_meta.dashboard WHERE base_id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            let autos = "SELECT id FROM mt_meta.automation WHERE base_id = $1";
            for sql in [
                "DELETE FROM mt_meta.automation_fired WHERE automation_id IN (AUTOS)",
                "DELETE FROM mt_meta.automation_run WHERE automation_id IN (AUTOS)",
                "DELETE FROM mt_meta.notification WHERE automation_id IN (AUTOS)",
                "DELETE FROM mt_meta.automation WHERE base_id = $1",
            ] {
                sqlx::query(&sql.replace("AUTOS", autos))
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
            }
            let files: Vec<(Option<String>,)> = sqlx::query_as(
                "SELECT storage_key FROM mt_meta.file WHERE base_id = $1 AND table_id IS NULL",
            )
            .bind(id)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?;
            blobs.extend(files.into_iter().filter_map(|r| r.0));
            sqlx::query("DELETE FROM mt_meta.file WHERE base_id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            let jobs: Vec<(Option<String>,)> =
                sqlx::query_as("SELECT storage_key FROM mt_meta.job WHERE base_id = $1")
                    .bind(id)
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(db_error)?;
            blobs.extend(jobs.into_iter().filter_map(|r| r.0));
            sqlx::query("DELETE FROM mt_meta.job WHERE base_id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            sqlx::query("DELETE FROM mt_meta.notification WHERE base_id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            sqlx::query("DELETE FROM mt_meta.base WHERE id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
    }
    crate::audit::log(
        &mut tx,
        crate::audit::entry(
            crate::audit::action::PURGE,
            match kind {
                TrashKind::Base => crate::audit::target::BASE,
                TrashKind::Table => crate::audit::target::TABLE,
                TrashKind::Field => crate::audit::target::FIELD,
                TrashKind::View => crate::audit::target::VIEW,
                TrashKind::Record => crate::audit::target::TABLE,
            },
        )
        .base(meta_base)
        .of(Some(id))
        .named(meta_name.unwrap_or_default()),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    // 记录的物理删除已由 record_capture_delete 广播。元数据删除后无法再通过 ID 定位。
    if kind != TrashKind::Record
        && let Some(base_id) = meta_base
    {
        let actor = audit::current().unwrap_or_else(audit::AuditCtx::system);
        live::notify(
            &pools.meta,
            &mt_core::live::Signal::Meta {
                entity: kind.as_str().to_owned(),
                op: "purge".to_owned(),
                base_id,
                table_id,
                id,
                actor_id: actor.actor_id,
                actor_kind: mt_core::history::ActorKind::parse(actor.actor_kind)
                    .unwrap_or(mt_core::history::ActorKind::System),
            },
        )
        .await;
    }
    for key in &blobs {
        if let Err(e) = storage.delete(key).await {
            tracing::warn!(key, error = %e, "彻底删除：文件内容没删掉");
        }
    }
    Ok(())
}

/// 到期清理（合同 §4.4）：`deleted_at` 早于 `before` 的，按「记录 → 字段 → 视图 → 表 → Base」彻底删除。
#[derive(Debug, Clone, Copy, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Purged {
    pub records: u64,
    pub fields: u64,
    pub views: u64,
    pub tables: u64,
    pub bases: u64,
    pub failed: u64,
}

pub async fn purge_expired(
    pools: &crate::Pools,
    storage: &dyn Storage,
    before: DateTime<Utc>,
    batch: i64,
) -> Result<Purged, AppError> {
    let mut out = Purged::default();
    for kind in TrashKind::purge_order() {
        let table = table_of(kind);
        let ids: Vec<Uuid> = sqlx::query_scalar(&format!(
            "SELECT id FROM {table} WHERE deleted_at IS NOT NULL AND deleted_at < $1 ORDER BY deleted_at LIMIT $2"
        ))
        .bind(before)
        .bind(batch)
        .fetch_all(&pools.meta)
        .await
        .map_err(db_error)?;
        for id in ids {
            match purge(pools, storage, kind, id).await {
                Ok(()) => match kind {
                    TrashKind::Record => out.records += 1,
                    TrashKind::Field => out.fields += 1,
                    TrashKind::View => out.views += 1,
                    TrashKind::Table => out.tables += 1,
                    TrashKind::Base => out.bases += 1,
                },
                Err(e) => {
                    out.failed += 1;
                    tracing::warn!(kind = kind.as_str(), %id, error = %e, "回收站到期清理：有一条没删掉");
                }
            }
        }
    }
    Ok(out)
}
