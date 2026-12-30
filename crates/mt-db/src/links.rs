//! 关联字段的写路径（合同 API-M7 §1；方案 §5）。
//!
//! - [`resolve_tx`]：把 patch 里每个 link 字段的新值验一遍（目标记录存在、没删、
//!   属于 options 指的那张表；目标表进了回收站 → 字段失效拒写），同时汇总要翻到
//!   对端的差异。形状校验（uuid 数组、去重保序）在 `normalize_value` 已做过。
//! - [`flip_tx`]：把差异写到对端反向字段。用 `ActorKind::System + cascade` 双保险：
//!   自动化扇出既看 `actor_kind <> 'automation'` 也看 `NOT is_cascade`（迁移 0006），
//!   所以镜像写不触发自动化；webhook 的扇出不过滤，镜像写照常发出（方案 §4）。
//!   对端 `version + 1`：拿着旧版本的人能感知「对面的格子被这次编辑连带改了」。
//! - [`unlink_tx`]：删记录时把别的表里指向它的链接摘掉（D4「同事务摘链、恢复不恢复」）。
//!   批量摘链走 `strip_removed_choices` 的先例：**不 bump version**——一次删除可能摘掉
//!   几百格，每格都占一个版本会让对端表的乐观锁全线冲突。
//!
//! 单向关联只校验不翻转（没有反向字段可翻）。
//!
//! # V2 甘特依赖（合同 API-M7 §1.7）
//!
//! 被某张甘特视图用作「前置字段」的单向自表 link，写入时多一道图校验：[`resolve_tx`] 先拒自环，
//! 再按表拿事务级 advisory lock 串行化图修改，把表记进事务局部 GUC `mtable.dep_dirty`；
//! 每个提交点（[`check_dirty_tx`）对**最终边集**跑一遍 DFS——批量替换、导入多行、回收站恢复、
//! 自动化都只看提交那一刻的图，不按中间态误判。新表 `mt_data.dependency_edge` 只存边的附加属性。

use std::collections::{BTreeMap, BTreeSet};
use std::collections::{HashMap, HashSet};

use mt_core::error::{AppError, ErrorCode};
use mt_core::field::FieldDef;
use mt_core::history::ActorKind;
use mt_core::meta::View;
use mt_core::record::TableSchema;
use mt_core::scope::Scope;
use mt_core::time;
use serde_json::{Map, Value};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::capture::{WriteCtx, set_write_context};
use crate::error::db_error;

// ───────────── V2 甘特依赖：图校验 ─────────────

/// 事务局部的脏表清单（逗号分隔的 table id）：提交点据此决定要扫哪些表。
const DIRTY_GUC: &str = "mtable.dep_dirty";
const REQUIRED_LINKS_GUC: &str = "mtable.required_links";
type Changed<'a> = [(&'a FieldDef, Vec<Uuid>, Vec<Uuid>)];

/// 检环报错时判可见性用的身份（与 [`WriteCtx::access`] 同形）：`None` = 没有身份上下文的系统路径
/// （回收站恢复），按全部可见处理。环上对它不可见的记录不进错误消息和 `details.records`（V2-2）。
pub type Access<'a> = Option<(&'a Scope, chrono_tz::Tz)>;

static FULL_ACCESS: std::sync::LazyLock<Scope> = std::sync::LazyLock::new(Scope::all);

fn scope_of<'a>(access: &Access<'a>) -> (&'a Scope, chrono_tz::Tz) {
    match access {
        Some((scope, tz)) => (scope, *tz),
        None => (&FULL_ACCESS, chrono_tz::UTC),
    }
}

/// 这张表的「前置字段」：活着的甘特视图 `config.predecessorFieldId` 指向的字段（字段 id + data 短键）。
pub(crate) async fn dependency_fields_tx(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
) -> Result<Vec<(Uuid, String)>, AppError> {
    sqlx::query_as::<_, (Uuid, String)>(
        "SELECT DISTINCT (v.config->>'predecessorFieldId')::uuid, f.key
         FROM mt_meta.view_def v
         JOIN mt_meta.field f ON f.id = (v.config->>'predecessorFieldId')::uuid
         WHERE v.table_id = $1 AND v.deleted_at IS NULL AND v.type = 'gantt'
           AND v.config ? 'predecessorFieldId'
           AND f.table_id = v.table_id AND f.type = 'link' AND f.deleted_at IS NULL
         ORDER BY 1",
    )
    .bind(table_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)
}

/// 写路径的依赖闸门：有变化的前置字段 → 自环立即拒绝 → 按表加事务级 advisory lock（并发各加相反
/// 方向时只让一个过去）→ 标脏，提交前 [`check_dirty_tx`] 对最终边集检环。没有碰前置字段零开销。
async fn dependency_guard_tx(
    tx: &mut Transaction<'_, Postgres>,
    schema: &TableSchema,
    record_id: Uuid,
    changed: &Changed<'_>,
    access: Access<'_>,
) -> Result<(), AppError> {
    let fields = dependency_fields_tx(tx, schema.table_id).await?;
    let mut touched: Vec<(&FieldDef, &Vec<Uuid>)> = Vec::new();
    for (f, new, _) in changed {
        if fields.iter().any(|(id, _)| *id == f.id) {
            touched.push((f, new));
        }
    }
    if touched.is_empty() {
        return Ok(());
    }
    for (f, new) in touched {
        if new.contains(&record_id) {
            let cycle = vec![record_id, record_id];
            let (visible, names) = cycle_names_tx(tx, schema.table_id, &cycle, access).await?;
            return Err(mt_core::dependency::cycle_error(
                f.id, &cycle, &visible, &names,
            ));
        }
    }
    lock_dependency_tx(tx, schema.table_id).await?;
    let (mut tables, _) = pending_checks(tx).await?;
    let me = schema.table_id.to_string();
    if !tables.contains(&me) {
        tables.push(me);
    }
    sqlx::query("SELECT set_config($1, $2, true)")
        .bind(DIRTY_GUC)
        .bind(tables.join(","))
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

/// 同一批次可以先拆旧关联再换绑。只记下发生过清空的必填格子，提交前复查存活记录。
async fn mark_empty_links(
    tx: &mut Transaction<'_, Postgres>,
    emptied: BTreeMap<Uuid, Vec<Uuid>>,
) -> Result<(), AppError> {
    if emptied.is_empty() {
        return Ok(());
    }
    let pending: Vec<_> = emptied
        .into_iter()
        .map(|(field_id, records)| serde_json::json!({"field_id":field_id, "records":records}))
        .collect();
    sqlx::query(
        "SELECT set_config($1, (COALESCE(NULLIF(current_setting($1, true), ''), '[]')::jsonb
              || $2::jsonb)::text, true)",
    )
    .bind(REQUIRED_LINKS_GUC)
    .bind(Value::Array(pending))
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

async fn pending_checks(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<(Vec<String>, Option<String>), AppError> {
    let (current, required): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT current_setting($1, true), NULLIF(current_setting($2, true), '')")
            .bind(DIRTY_GUC)
            .bind(REQUIRED_LINKS_GUC)
            .fetch_one(&mut **tx)
            .await
            .map_err(db_error)?;
    let tables = current
        .unwrap_or_default()
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    Ok((tables, required))
}

/// 提交点调用（records 的 insert / update / bulk、导入、回收站恢复都在 commit 前调一次）：
/// 本事务标脏的表逐个前置字段扫最终边集，成环 → `DEPENDENCY_CYCLE` 400，整笔回滚。
pub async fn check_dirty_tx(
    tx: &mut Transaction<'_, Postgres>,
    access: Access<'_>,
) -> Result<(), AppError> {
    let (tables, required) = pending_checks(tx).await?;
    if let Some(pending) = required {
        let missing: Option<Uuid> = sqlx::query_scalar(
            "SELECT f.id FROM jsonb_to_recordset($1::jsonb) AS p(field_id uuid, records uuid[])
             JOIN mt_meta.field f ON f.id = p.field_id AND f.is_required AND f.deleted_at IS NULL
             JOIN mt_data.record r ON r.table_id = f.table_id AND r.id = ANY(p.records)
             WHERE r.deleted_at IS NULL AND (r.data->f.key IS NULL OR r.data->f.key = '[]'::jsonb)
             LIMIT 1",
        )
        .bind(pending)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?;
        if let Some(field_id) = missing {
            return Err(AppError::new(
                ErrorCode::RequiredNullValues,
                "这次操作会清空必填关联，请先为相关记录换绑其他目标",
            )
            .with_details(
                serde_json::json!({"field":format!("data.{field_id}"), "fieldIds":[field_id]}),
            ));
        }
    }
    for table in tables {
        let table_id = Uuid::parse_str(&table).map_err(|_| AppError::internal("脏表标记损坏"))?;
        for (field_id, key) in dependency_fields_tx(tx, table_id).await? {
            scan_dependency_tx(tx, table_id, field_id, &key, access).await?;
        }
    }
    Ok(())
}

/// 按表拿图修改锁（串行化键 `mtable.dep:<tableId>`），再把这张表所有前置字段的边扫一遍。
/// 回收站恢复这类不走 `resolve_tx` 的写路径用它兜底。
pub async fn check_table_tx(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
    access: Access<'_>,
) -> Result<(), AppError> {
    lock_dependency_tx(tx, table_id).await?;
    for (field_id, key) in dependency_fields_tx(tx, table_id).await? {
        scan_dependency_tx(tx, table_id, field_id, &key, access).await?;
    }
    Ok(())
}

/// 事务级 advisory lock：同一张表的依赖图修改排队，检环看到的最终边集不会被并发事务穿插。
pub(crate) async fn lock_dependency_tx(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
) -> Result<(), AppError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('mtable.dep:' || $1::text, 0))")
        .bind(table_id.to_string())
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

/// 配置前置字段时（视图建 / 改的事务里）扫既有边：已经有环就不许把它当依赖字段。
pub async fn scan_field_cycles_tx(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
    field_id: Uuid,
    access: Access<'_>,
) -> Result<(), AppError> {
    let key: Option<String> = sqlx::query_scalar(
        "SELECT key FROM mt_meta.field WHERE id = $1 AND table_id = $2 AND deleted_at IS NULL",
    )
    .bind(field_id)
    .bind(table_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    let Some(key) = key else {
        return Ok(());
    };
    scan_dependency_tx(tx, table_id, field_id, &key, access).await
}

async fn scan_dependency_tx(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
    field_id: Uuid,
    key: &str,
    access: Access<'_>,
) -> Result<(), AppError> {
    let rows: Vec<(Uuid, Value)> = sqlx::query_as(
        "SELECT id, data -> $2::text FROM mt_data.record
         WHERE table_id = $1 AND deleted_at IS NULL
           AND jsonb_typeof(data -> $2::text) = 'array' AND data -> $2::text <> '[]'::jsonb",
    )
    .bind(table_id)
    .bind(key)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    let mut adj: mt_core::dependency::Adjacency = BTreeMap::new();
    for (succ, preds) in rows {
        for pred in ids_of(Some(&preds)) {
            adj.entry(pred).or_default().push(succ);
        }
    }
    let Some(cycle) = mt_core::dependency::any_cycle(&adj) else {
        return Ok(());
    };
    let (visible, names) = cycle_names_tx(tx, table_id, &cycle, access).await?;
    Err(mt_core::dependency::cycle_error(
        field_id, &cycle, &visible, &names,
    ))
}

/// 环上记录对 `access` 身份的可见性（行级权限）与主字段文本（主字段隐藏的读不出名字）。
/// 不可见的记录只进 `visible` 之外的名单——调用方用 [`cycle_error`] 把它们从消息和 details 里抹掉。
async fn cycle_names_tx(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
    ids: &[Uuid],
    access: Access<'_>,
) -> Result<(BTreeSet<Uuid>, BTreeMap<Uuid, String>), AppError> {
    let schema = crate::tables::load_schema_tx(tx, table_id).await?;
    let (scope, tz) = scope_of(&access);
    let mut visible = BTreeSet::new();
    for id in ids.iter().copied().collect::<BTreeSet<_>>() {
        if crate::records::row_in_scope(&mut **tx, &schema, id, scope, tz).await? {
            visible.insert(id);
        }
    }
    let Some(primary) = schema.primary().filter(|f| !scope.hides(f.id)) else {
        return Ok((visible, BTreeMap::new()));
    };
    let ids: Vec<Uuid> = visible.iter().copied().collect();
    let rows: Vec<(Uuid, Value)> = sqlx::query_as(
        "SELECT id, COALESCE(data -> $2::text, 'null'::jsonb) FROM mt_data.record WHERE id = ANY($1)",
    )
    .bind(ids)
    .bind(&primary.key)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok((
        visible,
        rows.into_iter()
            .map(|(id, v)| (id, mt_core::webhook::display_text(Some(primary), &v)))
            .collect(),
    ))
}

/// 删记录：同事务清掉以它为端的边属性（边本身由 [`unlink_tx`] 摘）。
pub(crate) async fn clear_record_edges_tx(
    tx: &mut Transaction<'_, Postgres>,
    record_id: Uuid,
) -> Result<(), AppError> {
    sqlx::query(
        "DELETE FROM mt_data.dependency_edge WHERE from_record_id = $1 OR to_record_id = $1",
    )
    .bind(record_id)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// 删字段 / 字段不再合规：清掉这个字段的全部边属性。
pub(crate) async fn clear_field_edges_tx(
    tx: &mut Transaction<'_, Postgres>,
    field_id: Uuid,
) -> Result<(), AppError> {
    sqlx::query("DELETE FROM mt_data.dependency_edge WHERE field_id = $1")
        .bind(field_id)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

/// 字段改完不再能当依赖（多条改单条）：把它从这张表所有甘特视图的 `predecessorFieldId` 摘掉，
/// 边属性一并清。没有视图引用它时什么都不做。
pub(crate) async fn demote_predecessor_tx(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
    field_id: Uuid,
) -> Result<(), AppError> {
    let views: Vec<(Uuid, Value)> = sqlx::query_as(
        "SELECT id, config FROM mt_meta.view_def
         WHERE table_id = $1 AND deleted_at IS NULL AND type = 'gantt'
           AND config->>'predecessorFieldId' = $2
         FOR UPDATE",
    )
    .bind(table_id)
    .bind(field_id.to_string())
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    if views.is_empty() {
        return Ok(());
    }
    for (view_id, mut config) in views {
        if let Some(obj) = config.as_object_mut() {
            obj.remove("predecessorFieldId");
        }
        // V4：系统清理不受锁限制，但配置版本照常 +1（旧页面保存会拿到 412）
        sqlx::query(
            "UPDATE mt_meta.view_def SET config = $2, updated_at = $3, config_version = config_version + 1 \
             WHERE id = $1",
        )
            .bind(view_id)
            .bind(config)
            .bind(time::now_ms())
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
    }
    clear_field_edges_tx(tx, field_id).await
}

/// 视图当前可用的前置字段：配置指到了它，而且此刻仍合规（本表、多条、单向 link）。
/// 字段被删 / 改坏而视图还没同步摘掉时，这里返回 `None`，events 与边属性接口都当作没配。
pub fn predecessor_field<'a>(view: &View, schema: &'a TableSchema) -> Option<&'a FieldDef> {
    view.config
        .predecessor_field_id
        .and_then(|id| schema.get(id))
        .filter(|f| mt_core::dependency::usable_as_predecessor(f, schema.table_id))
}

/// 一条依赖边的定位（边属性接口用）：哪个甘特视图（决定前置字段）+ 两端记录 id。
#[derive(Debug, Clone, Copy)]
pub struct DependencyEdgeRef<'a> {
    pub view: &'a View,
    pub schema: &'a TableSchema,
    pub from: Uuid,
    pub to: Uuid,
}

impl DependencyEdgeRef<'_> {
    /// 边属性接口的闸门：视图得是配了合规前置字段的甘特视图，两端记录都在本表、没删、对当前身份
    /// 可见，前置字段对它可写（只读字段连边属性也不给改，与隐藏同样 404），而且这条边真的存在
    /// （后继的前置里含前置）。任何一条不满足都是 404——看不见的东西与不存在的东西对外没有区别。
    /// 返回前置字段。
    async fn check(
        &self,
        data: &sqlx::PgPool,
        scope: &Scope,
        tz: chrono_tz::Tz,
    ) -> Result<FieldDef, AppError> {
        let gone = || AppError::new(ErrorCode::ResourceNotFound, "这条前置关系不存在");
        let Some(field) = predecessor_field(self.view, self.schema) else {
            return Err(gone());
        };
        if scope.hides(field.id) || scope.read_only.contains(&field.id) || scope.no_rows {
            return Err(gone());
        }
        let visible =
            crate::records::visible_ids(data, self.schema, &[self.from, self.to], scope, tz)
                .await?;
        if !visible.contains(&self.from) || !visible.contains(&self.to) {
            return Err(gone());
        }
        let preds: Option<Value> = sqlx::query_scalar(
            "SELECT COALESCE(data -> $2::text, '[]'::jsonb) FROM mt_data.record
             WHERE id = $1 AND table_id = $3 AND deleted_at IS NULL",
        )
        .bind(self.to)
        .bind(&field.key)
        .bind(self.schema.table_id)
        .fetch_optional(data)
        .await
        .map_err(db_error)?;
        if !ids_of(preds.as_ref()).contains(&self.from) {
            return Err(gone());
        }
        Ok(field.clone())
    }
}

fn edge_gone() -> AppError {
    AppError::new(ErrorCode::ResourceNotFound, "这条前置关系不存在")
}

/// 改一条依赖边的附加属性（合同 API-M7 §1.7）：`kind` / `lagDays` 给哪个改哪个，没给的保留原值；
/// 还没有行的边按默认 FS / 0 起算。只改类型与缓冲不改方向，所以不用再检环。
/// 权限判定在事务外；事务里锁住后继行再确认边还在——与「改前置列表」（`update_tx` 同样先锁这行）
/// 串行，不会给刚被摘掉的边留下属性行。`by` 记进 `created_by`。
pub async fn set_dependency_edge(
    data: &sqlx::PgPool,
    edge: DependencyEdgeRef<'_>,
    scope: &Scope,
    tz: chrono_tz::Tz,
    patch: mt_core::events::PatchDependency,
    by: Uuid,
) -> Result<mt_core::events::DependencyEdge, AppError> {
    let field = edge.check(data, scope, tz).await?;
    if let Some(lag) = patch.lag_days
        && lag.unsigned_abs() > mt_core::dependency::MAX_LAG_DAYS as u32
    {
        return Err(mt_core::field::invalid(
            "lagDays",
            format!("缓冲天数不能超过 ±{} 天", mt_core::dependency::MAX_LAG_DAYS),
        ));
    }
    let mut tx = data.begin().await.map_err(db_error)?;
    lock_edge_tx(&mut tx, edge, &field).await?;
    let current: Option<(String, i32)> = sqlx::query_as(
        "SELECT kind, lag_days FROM mt_data.dependency_edge
         WHERE field_id = $1 AND from_record_id = $2 AND to_record_id = $3",
    )
    .bind(field.id)
    .bind(edge.from)
    .bind(edge.to)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let (current_kind, current_lag) = current.unwrap_or(("FS".to_string(), 0));
    let kind = patch.kind.unwrap_or_else(|| {
        mt_core::dependency::DependencyKind::parse(&current_kind).unwrap_or_default()
    });
    let lag_days = patch.lag_days.unwrap_or(current_lag);
    sqlx::query(
        "INSERT INTO mt_data.dependency_edge (field_id, from_record_id, to_record_id, kind, lag_days, created_by)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (field_id, from_record_id, to_record_id)
         DO UPDATE SET kind = EXCLUDED.kind, lag_days = EXCLUDED.lag_days,
                       updated_at = date_trunc('milliseconds', now()),
                       created_by = COALESCE(mt_data.dependency_edge.created_by, EXCLUDED.created_by)",
    )
    .bind(field.id)
    .bind(edge.from)
    .bind(edge.to)
    .bind(format!("{kind:?}"))
    .bind(lag_days)
    .bind(by)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(mt_core::events::DependencyEdge {
        field_id: field.id,
        from_record_id: edge.from,
        to_record_id: edge.to,
        kind,
        lag_days,
        truncated: None,
    })
}

/// 边属性事务里的第一件事：锁住后继行，再确认这条边还在（权限判定在事务外做过了）。
async fn lock_edge_tx(
    tx: &mut Transaction<'_, Postgres>,
    edge: DependencyEdgeRef<'_>,
    field: &FieldDef,
) -> Result<(), AppError> {
    let preds: Option<Value> = sqlx::query_scalar(
        "SELECT COALESCE(data -> $2::text, '[]'::jsonb) FROM mt_data.record
         WHERE id = $1 AND table_id = $3 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(edge.to)
    .bind(&field.key)
    .bind(edge.schema.table_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    if !ids_of(preds.as_ref()).contains(&edge.from) {
        return Err(edge_gone());
    }
    Ok(())
}

/// 把一条边的附加属性清回默认（FS / 0）。与 [set_dependency_edge] 同样先锁后继行再确认边还在。
pub async fn reset_dependency_edge(
    data: &sqlx::PgPool,
    edge: DependencyEdgeRef<'_>,
    scope: &Scope,
    tz: chrono_tz::Tz,
) -> Result<(), AppError> {
    let field = edge.check(data, scope, tz).await?;
    let mut tx = data.begin().await.map_err(db_error)?;
    lock_edge_tx(&mut tx, edge, &field).await?;
    sqlx::query(
        "DELETE FROM mt_data.dependency_edge
         WHERE field_id = $1 AND from_record_id = $2 AND to_record_id = $3",
    )
    .bind(field.id)
    .bind(edge.from)
    .bind(edge.to)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(())
}

/// 为自动化和 Webhook 的文字模板批量读取关联主字段。
pub async fn display_labels(
    pools: &crate::Pools,
    requests: &HashMap<Uuid, HashSet<Uuid>>,
    tz: chrono_tz::Tz,
) -> Result<HashMap<Uuid, String>, AppError> {
    let mut labels = HashMap::new();
    for (target, ids) in requests {
        if ids.is_empty() {
            continue;
        }
        let schema = crate::tables::load_schema(&pools.meta, *target).await?;
        let found = record_labels(
            &pools.data,
            &schema,
            &Scope::all(),
            &ids.iter().copied().collect::<Vec<_>>(),
            tz,
        )
        .await?;
        labels.extend(found);
    }
    Ok(labels)
}

/// 批量读取指定记录的主字段，遵循目标表的行和字段权限。
pub async fn record_labels(
    data: &sqlx::PgPool,
    schema: &TableSchema,
    scope: &Scope,
    ids: &[Uuid],
    tz: chrono_tz::Tz,
) -> Result<Vec<(Uuid, String)>, AppError> {
    let Some(primary) = schema.primary().filter(|f| !scope.hides(f.id)) else {
        return Ok(Vec::new());
    };
    let visible = crate::records::visible_ids(data, schema, ids, scope, tz).await?;
    if visible.is_empty() {
        return Ok(Vec::new());
    }
    let visible: Vec<Uuid> = visible.into_iter().collect();
    let rows: Vec<(Uuid, Value)> = sqlx::query_as(
        "SELECT id, COALESCE(data -> $3::text, 'null'::jsonb) FROM mt_data.record \
         WHERE table_id = $1 AND id = ANY($2) AND deleted_at IS NULL",
    )
    .bind(schema.table_id)
    .bind(&visible)
    .bind(&primary.key)
    .fetch_all(data)
    .await
    .map_err(db_error)?;
    Ok(rows
        .into_iter()
        .map(|(id, value)| (id, mt_core::webhook::display_text(Some(primary), &value)))
        .collect())
}

/// 一处待翻转的对端格子。
#[derive(Debug)]
pub(crate) struct Flip {
    /// 对端表。
    pub table_id: Uuid,
    /// 对端记录（要改它格子的那条）。
    pub record_id: Uuid,
    /// 对端反向字段的 data 短键。
    pub key: String,
    /// 对端关联字段；用于校验单条关联的反向容量。
    pub field_id: Uuid,
    pub multiple: bool,
    pub required: bool,
    /// 把本记录 id 加进对端数组（新增链接 / 插入带值）。
    pub link: Option<Uuid>,
    /// 从对端数组摘掉本记录 id（移除链接 / 清空）。
    pub unlink: Option<Uuid>,
}

fn ids_of(v: Option<&Value>) -> Vec<Uuid> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().and_then(|s| Uuid::parse_str(s).ok()))
                .collect()
        })
        .unwrap_or_default()
}

fn link_error(code: ErrorCode, f: &FieldDef, message: impl std::fmt::Display) -> AppError {
    AppError::new(code, format!("data.{}：{message}", f.id))
        .with_details(serde_json::json!({ "field": format!("data.{}", f.id) }))
}

/// 写路径的 link 校验 + 差异汇总。`record_id` 是正在写的那条，`existing` 是它改前的
/// data（插入时 None）。只看有变化的字段：没动过的格子不花查询，也不会因为目标表已删
/// 而拦住别的字段的编辑。
pub(crate) async fn resolve_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &WriteCtx,
    schema: &TableSchema,
    record_id: Uuid,
    existing: Option<&Map<String, Value>>,
    keyed: &mut Map<String, Value>,
) -> Result<Vec<Flip>, AppError> {
    let fields: Vec<&FieldDef> = schema.fields.iter().filter(|f| f.ty.is_link()).collect();
    if fields.is_empty() {
        return Ok(Vec::new());
    }
    let changed: Vec<(&FieldDef, Vec<Uuid>, Vec<Uuid>)> = fields
        .iter()
        .filter_map(|f| {
            let new = ids_of(keyed.get(&f.key));
            let old = ids_of(existing.and_then(|e| e.get(&f.key)));
            (new != old).then_some((*f, new, old))
        })
        .collect();
    if changed.is_empty() {
        return Ok(Vec::new());
    }

    // 与字段设置的 FOR UPDATE 串行：写入可能拿到旧 schema，必须按事务内的最新基数再校验。
    let field_ids: Vec<Uuid> = changed.iter().map(|(f, _, _)| f.id).collect();
    let current: HashMap<Uuid, bool> = sqlx::query_as::<_, (Uuid, bool)>(
        "SELECT id, COALESCE((options->>'multiple')::boolean, true)
         FROM mt_meta.field WHERE id = ANY($1) AND type = 'link' AND deleted_at IS NULL
         ORDER BY id FOR SHARE",
    )
    .bind(&field_ids)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?
    .into_iter()
    .collect();
    for (f, new, _) in &changed {
        match current.get(&f.id) {
            None => return Err(link_error(ErrorCode::FieldInvalidated, f, "关联字段已删除")),
            Some(false) if new.len() > 1 => {
                return Err(link_error(
                    ErrorCode::ValidationFailed,
                    f,
                    "单条关联字段最多关联 1 条记录",
                ));
            }
            _ => {}
        }
    }

    // 目标表在回收站 → 这些字段已失效（D14 在写路径的落点：读时判定，写时拦截）。
    let targets: Vec<Uuid> = changed
        .iter()
        .filter_map(|(f, _, _)| f.link_options().map(|(t, _, _)| t))
        .collect();
    let trashed: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM mt_meta.table_def WHERE id = ANY($1) AND deleted_at IS NOT NULL",
    )
    .bind(&targets)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    for (f, _, _) in &changed {
        let Some((t, _, _)) = f.link_options() else {
            continue;
        };
        if trashed.contains(&t) {
            return Err(link_error(
                ErrorCode::FieldInvalidated,
                f,
                "关联的目标表已删除，先恢复它再改这个格子",
            ));
        }
    }

    // 目标记录存在性：每个有变化的字段一条 ANY 查询。
    for (f, new, old) in &changed {
        if new.is_empty() {
            continue;
        }
        let Some((t, bidirectional, _)) = f.link_options() else {
            continue;
        };
        // 全新引用尚不在删除事务的摘链扫描里，因此从校验到提交都要保护目标行。
        // 旧引用会被摘链扫描锁住本行，不再反向等目标锁。双向新增随后还要改镜像，直接拿写锁。
        let lock = if bidirectional {
            "FOR UPDATE"
        } else {
            // delete_tx 显式取 FOR UPDATE；普通属性修改不必阻塞单向引用。
            "FOR KEY SHARE"
        };
        let found: Vec<Uuid> = sqlx::query_scalar(&format!(
            "WITH added AS (
                SELECT id FROM mt_data.record
                 WHERE id = ANY($1) AND table_id = $2 AND deleted_at IS NULL
                   AND NOT (id = ANY($3)) ORDER BY id {lock}
             )
             SELECT id FROM added UNION ALL
             SELECT id FROM mt_data.record
              WHERE id = ANY($1) AND table_id = $2 AND deleted_at IS NULL AND id = ANY($3)"
        ))
        .bind(new)
        .bind(t)
        .bind(old)
        .fetch_all(&mut **tx)
        .await
        .map_err(db_error)?;
        let access = crate::permissions::linked_access(tx, t, ctx).await?;
        for id in new {
            let mut visible = found.contains(id);
            if visible
                && !old.contains(id)
                && let Some((target, sc, tz)) = &access
            {
                visible = crate::records::row_in_scope(&mut **tx, target, *id, sc, *tz).await?;
            }
            if !visible {
                return Err(link_error(
                    ErrorCode::LinkTargetNotFound,
                    f,
                    format!("关联的目标记录不存在：{id}"),
                ));
            }
        }
    }
    let access: Access<'_> = ctx.access.as_ref().map(|(sc, tz)| (sc, *tz));
    dependency_guard_tx(tx, schema, record_id, &changed, access).await?;
    // 摘掉的前置：边属性同事务清掉，免得日后重新连上时复活旧的类型 / 缓冲。只看同表单向 link
    // （只有它们可能当过前置字段），别的关联字段没有属性行可清。
    for (f, new, old) in &changed {
        if f.link_options() != Some((schema.table_id, false, None)) {
            continue;
        }
        let removed: Vec<Uuid> = old.iter().copied().filter(|o| !new.contains(o)).collect();
        if removed.is_empty() {
            continue;
        }
        sqlx::query(
            "DELETE FROM mt_data.dependency_edge
             WHERE field_id = $1 AND to_record_id = $2 AND from_record_id = ANY($3)",
        )
        .bind(f.id)
        .bind(record_id)
        .bind(&removed)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    }

    // 翻转差异：双向才有。反向字段的 key 从元数据里取（建字段时已互相回填）。
    let mut flips = Vec::new();
    let mut rev_keys: HashMap<Uuid, (String, bool, bool)> = HashMap::new();
    for (f, new, old) in &changed {
        let Some((t, true, Some(rev_id))) = f.link_options() else {
            continue;
        };
        let (rev_key, rev_multiple, rev_required) = match rev_keys.get(&rev_id) {
            Some(meta) => meta.clone(),
            None => {
                let row: Option<(String, Option<Uuid>, String, bool, bool)> = sqlx::query_as(
                    "SELECT key, (options->>'tableId')::uuid, type,
                            COALESCE((options->>'multiple')::boolean, true), is_required
                     FROM mt_meta.field WHERE id = $1 AND deleted_at IS NULL FOR SHARE",
                )
                .bind(rev_id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(db_error)?;
                let Some((k, back, ty, multiple, required)) = row else {
                    return Err(AppError::internal(format!(
                        "反向字段 {rev_id} 不存在：元数据损坏"
                    )));
                };
                if ty != "link" || back != Some(schema.table_id) {
                    return Err(AppError::internal(format!(
                        "反向字段 {rev_id} 不指回本表：元数据损坏"
                    )));
                }
                rev_keys.insert(rev_id, (k.clone(), multiple, required));
                (k, multiple, required)
            }
        };
        for id in new.iter().filter(|id| !old.contains(id)) {
            flips.push(Flip {
                table_id: t,
                record_id: *id,
                key: rev_key.clone(),
                field_id: rev_id,
                multiple: rev_multiple,
                required: rev_required,
                link: Some(record_id),
                unlink: None,
            });
        }
        for id in old.iter().filter(|id| !new.contains(id)) {
            flips.push(Flip {
                table_id: t,
                record_id: *id,
                key: rev_key.clone(),
                field_id: rev_id,
                multiple: rev_multiple,
                required: rev_required,
                link: None,
                unlink: Some(record_id),
            });
        }
    }
    Ok(flips)
}

/// 把翻转差异写到对端。身份换成 `System + cascade`：捕获触发器按「系统连带」记
/// （不触发自动化），完了恢复调用方的身份——同一事务里后面可能还有别的语句（bulk）。
pub(crate) async fn flip_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &WriteCtx,
    flips: Vec<Flip>,
) -> Result<(), AppError> {
    if flips.is_empty() {
        return Ok(());
    }
    let mirror = WriteCtx {
        access: None,
        actor: ctx.actor.as_kind(ActorKind::System),
        cascade: true,
        bulk_id: ctx.bulk_id,
        source: ctx.source.clone(),
        txn_id: ctx.txn_id,
    };
    set_write_context(tx, &mirror).await?;
    let mut emptied = BTreeMap::<Uuid, Vec<Uuid>>::new();
    for f in flips {
        // 锁对端行再改：两个并发编辑把同一条对端记录加进各自链接时，两次都会留下来。
        let row = sqlx::query_as::<_, (i32, Value)>(
            "SELECT version, data FROM mt_data.record
             WHERE id = $1 AND table_id = $2 AND deleted_at IS NULL FOR UPDATE",
        )
        .bind(f.record_id)
        .bind(f.table_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?;
        let Some((version, data)) = row else {
            // 对端刚被删：它的 delete_tx 会把所有指向它的链接摘掉，这里不用翻。
            continue;
        };
        let access = crate::permissions::linked_access(tx, f.table_id, ctx).await?;
        if let Some((target, sc, tz)) = &access {
            let field = target.fields.iter().find(|field| field.key == f.key);
            if field.is_none_or(|field| sc.hides(field.id) || sc.freezes(field.id))
                || !crate::records::row_in_scope(&mut **tx, target, f.record_id, sc, *tz).await?
            {
                return Err(AppError::new(
                    ErrorCode::Forbidden,
                    "没有反向关联的修改权限",
                ));
            }
        }
        let mut obj = data.as_object().cloned().unwrap_or_default();
        let mut arr: Vec<Value> = obj
            .get(&f.key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if let Some(unlink) = f.unlink {
            let dead = unlink.to_string();
            arr.retain(|v| v.as_str() != Some(&dead));
        }
        if let Some(link) = f.link {
            let id = link.to_string();
            if !f.multiple && arr.iter().any(|v| v.as_str() != Some(&id)) {
                let field = format!("data.{}", f.field_id);
                return Err(AppError::new(
                    ErrorCode::ValidationFailed,
                    format!("{field}：反向关联字段只允许关联一条记录"),
                )
                .with_details(serde_json::json!({ "field": field })));
            }
            if !arr.iter().any(|v| v.as_str() == Some(&id)) {
                arr.push(Value::String(id));
            }
        }
        if arr.is_empty() {
            if f.required {
                emptied.entry(f.field_id).or_default().push(f.record_id);
            }
            obj.remove(&f.key);
        } else {
            obj.insert(f.key.clone(), Value::Array(arr));
        }
        if Value::Object(obj.clone()) == data {
            // 镜像已经到位（撤销回放、回收站恢复会把链接原样带回）：不写、不占版本
            continue;
        }
        let now = time::now_ms();
        sqlx::query(
            "UPDATE mt_data.record SET data = $3, version = version + 1, updated_by = $4, updated_at = $5
             WHERE id = $1 AND version = $2",
        )
        .bind(f.record_id)
        .bind(version)
        .bind(Value::Object(obj))
        .bind(ctx.actor.user_id)
        .bind(now)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
        if let Some((target, sc, tz)) = &access
            && !crate::records::row_in_scope(&mut **tx, target, f.record_id, sc, *tz).await?
        {
            return Err(AppError::new(ErrorCode::Forbidden, "反向关联超出权限范围"));
        }
    }
    mark_empty_links(tx, emptied).await?;
    set_write_context(tx, ctx).await?;
    Ok(())
}

/// 删记录时摘掉全库指向它的链接（含单向）。批量 UPDATE 一次一张表，
/// 数组去掉本 id、空了就删整个键；身份 System + cascade，不 bump version（模块注释）。
pub(crate) async fn unlink_tx(
    tx: &mut Transaction<'_, Postgres>,
    schema: &TableSchema,
    ctx: &WriteCtx,
    record_id: Uuid,
) -> Result<(), AppError> {
    // 谁指向这张表：type=link 且 options->>'tableId' = 本表。单向字段也算——它们也存着我的 id。
    let inbound: Vec<(Uuid, Uuid, String, bool)> = sqlx::query_as(
        "SELECT table_id, id, key, is_required FROM mt_meta.field
         WHERE type = 'link' AND deleted_at IS NULL AND options->>'tableId' = $1
         ORDER BY table_id, id FOR SHARE",
    )
    .bind(schema.table_id.to_string())
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    if inbound.is_empty() {
        return Ok(());
    }
    let mirror = WriteCtx {
        access: None,
        actor: ctx.actor.as_kind(ActorKind::System),
        cascade: true,
        bulk_id: ctx.bulk_id,
        source: ctx.source.clone(),
        txn_id: ctx.txn_id,
    };
    set_write_context(tx, &mirror).await?;
    let dead = record_id.to_string();
    let mut emptied = BTreeMap::new();
    for (x_table, field_id, key, required) in inbound {
        // 等行锁期间可能有人追加了别的目标。先按 id 加锁，再从拿到的最新数组只移除当前 id。
        let records: Vec<Uuid> = sqlx::query_scalar(
            "WITH locked AS (
                SELECT id, data FROM mt_data.record
                 WHERE table_id = $1 AND deleted_at IS NULL
                   AND jsonb_typeof(data->$2::text) = 'array' AND (data->$2::text) ? $3
                 ORDER BY id FOR UPDATE
             ), changed AS (
                UPDATE mt_data.record r SET data = CASE
                  WHEN (s.data->$2::text) - $3::text = '[]'::jsonb THEN s.data - $2::text
                  ELSE jsonb_set(s.data, ARRAY[$2]::text[], (s.data->$2::text) - $3::text) END
                FROM locked s WHERE r.id = s.id
                RETURNING r.id, r.data
             )
             SELECT id FROM changed WHERE $4 AND NOT (data ? $2)",
        )
        .bind(x_table)
        .bind(&key)
        .bind(&dead)
        .bind(required)
        .fetch_all(&mut **tx)
        .await
        .map_err(db_error)?;
        if !records.is_empty() {
            emptied.insert(field_id, records);
        }
    }
    mark_empty_links(tx, emptied).await?;
    set_write_context(tx, ctx).await?;
    Ok(())
}

/// 链接候选（picker，合同 API-M7 §1.4）：文本主字段模糊搜索，自动编号主字段精确搜索。
/// 复用记录查询的整套机制——行级过滤（scope 合并）、游标翻页、position 顺序——
/// 保证「picker 搜得到的一定是记录接口也读得到的」。
#[derive(Debug)]
pub struct LinkCandidates {
    pub items: Vec<(Uuid, String)>,
    pub next_cursor: Option<String>,
}

/// `limit` 已由 API 层校验（默认 10，1..=50）。目标表在回收站 → `FIELD_INVALIDATED`。
pub async fn candidates(
    data: &sqlx::PgPool,
    target: &TableSchema,
    scope: &Scope,
    q: &str,
    limit: u64,
    cursor: Option<&str>,
    default_tz: chrono_tz::Tz,
) -> Result<LinkCandidates, AppError> {
    candidates_with_filter(data, target, scope, q, limit, cursor, default_tz, None).await
}

/// 按字段配置和填写中的上级关联值查询候选。缺少上级值时不返回候选。
#[allow(clippy::too_many_arguments)]
pub async fn filtered_candidates(
    data: &sqlx::PgPool,
    target: &TableSchema,
    scope: &Scope,
    field: &FieldDef,
    source_value: Option<&str>,
    q: &str,
    limit: u64,
    cursor: Option<&str>,
    default_tz: chrono_tz::Tz,
) -> Result<LinkCandidates, AppError> {
    let filter = match &field.options {
        mt_core::field::FieldOptions::Link {
            filter: Some(raw), ..
        } => {
            let rule: mt_core::field::LinkFilter = serde_json::from_value(raw.clone())
                .map_err(|_| mt_core::field::invalid("options.filter", "筛选配置无效"))?;
            let ids: Vec<Uuid> = match source_value {
                Some(s) if s.len() <= 65536 => serde_json::from_str(s)
                    .map_err(|_| mt_core::field::invalid("sourceValue", "需要 UUID 数组"))?,
                Some(_) => return Err(mt_core::field::invalid("sourceValue", "值过长")),
                None => Vec::new(),
            };
            if ids.is_empty() {
                return Ok(LinkCandidates {
                    items: Vec::new(),
                    next_cursor: None,
                });
            }
            if ids.len() > mt_core::field::MAX_LINK_ITEMS {
                return Err(mt_core::field::invalid("sourceValue", "关联记录数量超限"));
            }
            if scope.hides(rule.target_field_id)
                || !target
                    .get(rule.target_field_id)
                    .is_some_and(|f| f.ty.is_link())
            {
                return Err(mt_core::field::invalid("options.filter", "筛选字段已失效"));
            }
            let rules: Vec<_> = ids.chunks(mt_core::query::MAX_IN_ITEMS)
                .map(|chunk| serde_json::json!({ "fieldId": rule.target_field_id, "op": "contains", "value": chunk }))
                .collect();
            Some(serde_json::json!({ "conj": "or", "children": rules }))
        }
        _ => None,
    };
    candidates_with_filter(data, target, scope, q, limit, cursor, default_tz, filter).await
}

#[allow(clippy::too_many_arguments)]
async fn candidates_with_filter(
    data: &sqlx::PgPool,
    target: &TableSchema,
    scope: &Scope,
    q: &str,
    limit: u64,
    cursor: Option<&str>,
    default_tz: chrono_tz::Tz,
    extra: Option<Value>,
) -> Result<LinkCandidates, AppError> {
    let trashed: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM mt_meta.table_def WHERE id = $1 AND deleted_at IS NOT NULL",
    )
    .bind(target.table_id)
    .fetch_optional(data)
    .await
    .map_err(db_error)?;
    if trashed.is_some() {
        return Err(AppError::new(
            ErrorCode::FieldInvalidated,
            "关联的目标表已删除，恢复它之后才能挑选",
        ));
    }
    let Some(p) = target.primary() else {
        return Err(AppError::internal("目标表没有主字段"));
    };
    let mut body = serde_json::Map::new();
    body.insert("limit".into(), serde_json::json!(limit));
    let query = q.trim();
    let mut rules = Vec::new();
    if let Some(rule) = extra {
        rules.push(rule);
    }
    if !query.is_empty() {
        let rule = if p.ty == mt_core::field::FieldType::AutoNumber {
            if !query.bytes().all(|b| b.is_ascii_digit()) {
                return Ok(LinkCandidates {
                    items: Vec::new(),
                    next_cursor: None,
                });
            }
            let Ok(number) = query.parse::<i64>() else {
                return Ok(LinkCandidates {
                    items: Vec::new(),
                    next_cursor: None,
                });
            };
            serde_json::json!({ "fieldId": p.id, "op": "eq", "value": number })
        } else {
            serde_json::json!({ "fieldId": p.id, "op": "contains", "value": query })
        };
        rules.push(rule);
    }
    if !rules.is_empty() {
        body.insert(
            "filter".into(),
            serde_json::json!({ "conj": "and", "children": rules }),
        );
    }
    if let Some(c) = cursor {
        body.insert("cursor".into(), serde_json::json!(c));
    }
    let rq: mt_core::query::RecordQuery =
        serde_json::from_value(serde_json::Value::Object(body))
            .map_err(|_| AppError::new(ErrorCode::ValidationFailed, "查询参数不合法"))?;
    let page =
        crate::records::search_in(data, target, &rq, None, Vec::new(), default_tz, scope).await?;
    let items = page
        .records
        .iter()
        .map(|r| {
            let raw = r
                .data
                .get(p.id.to_string())
                .unwrap_or(&serde_json::Value::Null);
            (r.id, mt_core::webhook::display_text(Some(p), raw))
        })
        .collect();
    Ok(LinkCandidates {
        items,
        next_cursor: page.next_cursor,
    })
}
