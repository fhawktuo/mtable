//! C1 撤销（实施方案 12 · C1，合同 docs/API-M1.md §2.6）：登记与回放。纯规则在 [mt_core::undo]。
//!
//! 登记：登录用户的交互写入带着接口层签发的事务 id（[WriteCtx::txn_id] → 会话变量 mt.txn_id），
//! 捕获触发器把它记在本事务的每一行捕获上；提交前 [enroll_tx] 按它取回全部捕获行——含双向镜像 /
//! 摘链的连带行——写成 undo_action + 有序 undo_detail。自动化、公开表单、MCP、导入不签发 id，不登记。
//!
//! 回放：[apply] 在一个事务里锁动作头和全部受影响行，先校验每条明细（身份、时限、权限、字段还在、
//! 类型没变、写后版本或连续撤销链、唯一、引用存活、附件还在），任一不过整批 UNDO_CONFLICT、什么都不写；
//! 然后回填：先逆序做主边（撤销新增 = 软删，撤销修改 = 按字段回填旧值，撤销删除 = 从回收站恢复），
//! 再逆序补连带行——双向镜像只按主边重放，对端已经一致的连带行跳过。撤销写入带 source.undoOf，
//! 扇出函数据此排除自动化 / Webhook / 关注者通知。

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Duration, Utc};
use mt_core::{
    error::{AppError, ErrorCode},
    field::FieldDef,
    history::{ActorKind, Op},
    record::TableSchema,
    scope::Scope,
    time,
    undo::{
        Change, TxnKind, UndoOp, UndoRecord, UndoResult, changes_of, conflict, patch_of, source_of,
    },
};
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    PgPool, bootstrap::Actor, capture::WriteCtx, error::db_error, links, records,
    tables::lock_write_schema,
};

/// 一条登记的明细（undo_detail 行）。
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Detail {
    pub seq: i32,
    pub table_id: Uuid,
    pub record_id: Uuid,
    pub op: String,
    pub is_cascade: bool,
    pub pre_version: Option<i32>,
    pub post_version: i32,
    pub before: Option<Value>,
    pub after: Option<Value>,
    /// 非连带行的字段级变化；连带行为 null。
    pub changes: Option<Value>,
}

/// 捕获缓冲里本事务的一行（登记时读）。
#[derive(sqlx::FromRow)]
struct Captured {
    table_id: Uuid,
    record_id: Uuid,
    op: String,
    is_cascade: bool,
    before: Option<Value>,
    after: Option<Value>,
}

/// 受影响行的当前状态（加锁后读）。
#[derive(Debug, Clone, sqlx::FromRow)]
struct CurRow {
    id: Uuid,
    table_id: Uuid,
    version: i32,
    data: Value,
    deleted_at: Option<DateTime<Utc>>,
}

impl CurRow {
    fn keyed(&self) -> Map<String, Value> {
        self.data.as_object().cloned().unwrap_or_default()
    }
}

fn data_of(row: &Value) -> Value {
    row.get("data").cloned().unwrap_or(Value::Null)
}

/// 同一事务可能通过多条双向关联边连续改到同一条镜像记录。把连续的更新明细合成「第一次之前 →
/// 最后一次之后」，否则撤销时每条明细都会拿最终记录状态和中间快照比较并报 link_changed。
/// 同一记录在一个事务里混合了更新与删除 / 新增一类操作时，不能安全折成一条撤销明细，原写入回滚。
fn coalesce_updates(rows: Vec<Captured>) -> Result<Vec<Captured>, AppError> {
    let mut positions = HashMap::<Uuid, usize>::new();
    let mut merged = Vec::<(usize, Captured)>::new();
    for (position, row) in rows.into_iter().enumerate() {
        if let Some(index) = positions.get(&row.record_id).copied() {
            let existing = &mut merged[index].1;
            if existing.op != "update" || row.op != "update" {
                return Err(AppError::new(
                    ErrorCode::WriteConflict,
                    "同一事务对一条记录产生了不兼容的多次变更，请拆分请求后重试",
                )
                .with_details(json!({ "recordId": row.record_id })));
            }
            if version_of(row.before.as_ref()) < version_of(existing.before.as_ref()) {
                existing.before = row.before;
            }
            // 捕获行已按事件顺序读取。摘链不增加版本，同版本也要取最后一次摘链后的值。
            if version_of(row.after.as_ref()) >= version_of(existing.after.as_ref()) {
                existing.after = row.after;
            }
            existing.is_cascade &= row.is_cascade;
            merged[index].0 = position;
        } else {
            positions.insert(row.record_id, merged.len());
            merged.push((position, row));
        }
    }
    merged.sort_by_key(|(position, _)| *position);
    Ok(merged.into_iter().map(|(_, row)| row).collect())
}

fn version_of(row: Option<&Value>) -> Option<i32> {
    row.and_then(|r| r.get("version"))
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
}

/// 写事务提交前登记：按 mt.txn_id 取本事务的全部捕获行（含连带行），写动作头与有序明细。
/// 没签发事务 id、或不是登录用户写的（自动化 / 系统）→ 什么都不做。
pub(crate) async fn enroll_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &WriteCtx,
    schema: &TableSchema,
    kind: TxnKind,
) -> Result<(), AppError> {
    let Some(txn_id) = ctx.txn_id else {
        return Ok(());
    };
    if ctx.actor.kind != ActorKind::User {
        return Ok(());
    }
    let rows: Vec<Captured> = sqlx::query_as(
        "SELECT table_id, record_id, op, is_cascade, before, after
         FROM mt_meta.capture_buffer
         WHERE txn_id = $1
         ORDER BY occurred_at, id",
    )
    .bind(txn_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    let rows = coalesce_updates(rows)?;
    if rows.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO mt_meta.undo_action (id, user_id, kind, table_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(txn_id)
    .bind(ctx.actor.user_id)
    .bind(kind.as_str())
    .bind(schema.table_id)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    for (seq, row) in rows.iter().enumerate() {
        let before = row.before.as_ref().map(data_of);
        let after = row.after.as_ref().map(data_of);
        // 硬删（彻底清理）没有 after：版本按写前 + 1 记，回放时记录已不在 → 整批冲突
        let post_version = version_of(row.after.as_ref())
            .or_else(|| version_of(row.before.as_ref()).map(|v| v + 1));
        let changes = if row.is_cascade || row.table_id != schema.table_id {
            Value::Null
        } else {
            serde_json::to_value(changes_of(
                schema,
                before.as_ref().and_then(Value::as_object),
                after.as_ref().and_then(Value::as_object),
            ))
            .map_err(|e| AppError::internal("序列化撤销明细失败").with_source(e))?
        };
        let seq: i32 = seq.try_into().unwrap_or(i32::MAX);
        sqlx::query(
            "INSERT INTO mt_meta.undo_detail
                (action_id, seq, table_id, record_id, op, is_cascade, pre_version, post_version,
                 before, after, changes)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(txn_id)
        .bind(seq)
        .bind(row.table_id)
        .bind(row.record_id)
        .bind(&row.op)
        .bind(row.is_cascade)
        .bind(version_of(row.before.as_ref()))
        .bind(post_version)
        .bind(&before)
        .bind(&after)
        .bind(changes)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    }
    Ok(())
}

/// 动作属于谁、在哪张表：接口层据此算权限范围。不存在或不是本人的 → UNDO_NOT_FOUND（不泄露存在性）。
pub async fn table_of(data: &PgPool, txn_id: Uuid, user_id: Uuid) -> Result<Uuid, AppError> {
    let row = sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT user_id, table_id FROM mt_meta.undo_action WHERE id = $1",
    )
    .bind(txn_id)
    .fetch_optional(data)
    .await
    .map_err(db_error)?;
    match row {
        Some((owner, table_id)) if owner == user_id => Ok(table_id),
        _ => Err(not_found()),
    }
}

fn not_found() -> AppError {
    AppError::new(ErrorCode::UndoNotFound, "没有这个可撤销的动作")
}

/// 回放的每一步。
#[derive(Debug)]
enum Step {
    /// 撤销新增：软删。
    Remove,
    /// 撤销修改：按字段回填旧值（字段 id 为键）。
    Revert(Value),
    /// 撤销删除：从回收站恢复。
    Restore,
    /// 连带行：把主边没覆盖到的链接字段补回原值（字段 id 为键）。
    Mirror(Map<String, Value>),
    /// 对端已一致 / 已进回收站：不用动。
    Skip,
}

/// 回放一个可撤销事务。重复请求返回首次的结果；任一明细校验不过整批 UNDO_CONFLICT。
pub async fn apply(
    data: &PgPool,
    txn_id: Uuid,
    actor: Actor,
    scope: &Scope,
    tz: chrono_tz::Tz,
) -> Result<UndoResult, AppError> {
    let mut tx = data.begin().await.map_err(db_error)?;
    let action = sqlx::query_as::<_, (Uuid, DateTime<Utc>, Option<DateTime<Utc>>, Option<Value>)>(
        "SELECT user_id, created_at, undone_at, undo_result
         FROM mt_meta.undo_action WHERE id = $1 FOR UPDATE",
    )
    .bind(txn_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let Some((user_id, created_at, undone_at, undo_result)) = action else {
        return Err(not_found());
    };
    if user_id != actor.user_id {
        return Err(not_found());
    }
    if undone_at.is_some() {
        return match undo_result {
            Some(v) => serde_json::from_value::<UndoResult>(v)
                .map_err(|e| AppError::internal("撤销结果解析失败").with_source(e)),
            None => Err(AppError::internal("撤销结果缺失")),
        };
    }
    if created_at < time::now_ms() - Duration::hours(mt_core::undo::UNDO_TTL_HOURS) {
        return Err(AppError::new(
            ErrorCode::UndoExpired,
            "这个动作已超过 24 小时，不能再撤销",
        ));
    }

    let details: Vec<Detail> = sqlx::query_as(
        "SELECT seq, table_id, record_id, op, is_cascade, pre_version, post_version, before, after, changes
         FROM mt_meta.undo_detail WHERE action_id = $1 ORDER BY seq",
    )
    .bind(txn_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    if details.is_empty() {
        return Err(AppError::internal("撤销明细缺失"));
    }

    let mut schemas = BTreeMap::new();
    for table_id in details
        .iter()
        .map(|d| d.table_id)
        .collect::<std::collections::BTreeSet<_>>()
    {
        let schema = lock_write_schema(&mut tx, table_id).await.map_err(|e| {
            if e.code == ErrorCode::ResourceNotFound {
                conflict("table_deleted", "表已删除", None, None)
            } else {
                e
            }
        })?;
        schemas.insert(table_id, schema);
    }
    // 按稳定顺序锁全部受影响行（含连带行），再读当前状态
    let mut ids: Vec<Uuid> = details.iter().map(|d| d.record_id).collect();
    ids.sort();
    ids.dedup();
    sqlx::query("SELECT id FROM mt_data.record WHERE id = ANY($1) ORDER BY id FOR UPDATE")
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    let rows: Vec<CurRow> = sqlx::query_as(
        "SELECT id, table_id, version, data, deleted_at FROM mt_data.record WHERE id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let cur: HashMap<Uuid, CurRow> = rows.into_iter().map(|r| (r.id, r)).collect();
    // 先校验全部明细，再动任何一行
    let restoring: Vec<_> = details
        .iter()
        .filter(|d| !d.is_cascade && Op::parse(&d.op) == Some(Op::Delete))
        .map(|d| d.record_id)
        .collect();
    let mut steps = Vec::with_capacity(details.len());
    for d in &details {
        steps
            .push(plan_detail(&mut tx, d, &cur, &schemas, scope, actor.user_id, &restoring).await?);
    }

    // 回填：主边逆序，再连带行逆序（镜像只按主边重放）
    let ctx = WriteCtx::from(actor)
        .scoped(scope, tz)
        .with_source(source_of(txn_id));
    crate::capture::set_write_context(&mut tx, &ctx).await?;
    let mut out: Vec<UndoRecord> = Vec::new();
    for (d, step) in details.iter().zip(&steps).rev() {
        if d.is_cascade {
            continue;
        }
        let Some(row) = cur.get(&d.record_id) else {
            return Err(AppError::internal("加锁后的记录不见了"));
        };
        let schema = &schemas[&row.table_id];
        match step {
            Step::Remove => {
                records::delete_tx(&mut tx, schema, &ctx, d.record_id, Some(row.version)).await?;
                out.push(UndoRecord {
                    record_id: d.record_id,
                    table_id: row.table_id,
                    op: UndoOp::Removed,
                    version: 0,
                });
            }
            Step::Revert(patch) => {
                // 主边回填可能已被镜像带到位：值都一样就不多占一个版本
                let now = current_data(&mut tx, d.record_id).await?;
                let target = d.before.as_ref().and_then(Value::as_object);
                if changes_of(schema, Some(&now.1), target).is_empty() {
                    continue;
                }
                records::update_tx(&mut tx, schema, &ctx, d.record_id, Some(now.0), patch).await?;
                out.push(UndoRecord {
                    record_id: d.record_id,
                    table_id: row.table_id,
                    op: UndoOp::Reverted,
                    version: 0,
                });
            }
            Step::Restore => {
                let n = sqlx::query(
                    "UPDATE mt_data.record
                     SET deleted_at = NULL, deleted_by = NULL, version = version + 1,
                         updated_by = $2, updated_at = $3
                     WHERE id = $1 AND deleted_at IS NOT NULL",
                )
                .bind(d.record_id)
                .bind(actor.user_id)
                .bind(time::now_ms())
                .execute(&mut *tx)
                .await
                .map_err(|e| {
                    let mapped = db_error(e);
                    if mapped.code == ErrorCode::DuplicateValue {
                        let field_id = mapped
                            .details
                            .as_ref()
                            .and_then(|details| details.get("fieldId"))
                            .and_then(Value::as_str)
                            .and_then(|raw| Uuid::parse_str(raw).ok());
                        conflict(
                            "unique_conflict",
                            "恢复会与现有记录的唯一值冲突，不能撤销",
                            Some(d.record_id),
                            field_id,
                        )
                    } else {
                        mapped
                    }
                })?
                .rows_affected();
                if n != 1 {
                    return Err(AppError::internal("恢复回收站记录失败"));
                }
                out.push(UndoRecord {
                    record_id: d.record_id,
                    table_id: row.table_id,
                    op: UndoOp::Restored,
                    version: 0,
                });
            }
            _ => {}
        }
    }
    for (d, step) in details.iter().zip(&steps).rev() {
        if !d.is_cascade {
            continue;
        }
        if let Step::Mirror(patch) = step {
            // 镜像只按主边重放：主边回填时双向关联已经把这一行带到位，就不再写
            let scoped = WriteCtx {
                access: Some((scope.table(d.table_id).clone(), tz)),
                ..ctx.clone()
            };
            let schema = &schemas[&d.table_id];
            let after = d.after.as_ref().and_then(Value::as_object);
            let (version, now) = current_data(&mut tx, d.record_id).await?;
            let mut rest = patch.clone();
            for (fid, bv) in patch {
                let Some(f) = schema.get_str(fid) else {
                    continue;
                };
                let cv = now.get(&f.key);
                if same(cv, Some(bv)) {
                    rest.remove(fid);
                } else if !same(cv, after.and_then(|a| a.get(&f.key))) {
                    return Err(conflict(
                        "link_changed",
                        "关联对端已被别人改过，不能自动回填",
                        Some(d.record_id),
                        Some(f.id),
                    ));
                }
            }
            if rest.is_empty() {
                continue;
            }
            crate::capture::set_write_context(&mut tx, &scoped).await?;
            records::update_tx(
                &mut tx,
                schema,
                &scoped,
                d.record_id,
                Some(version),
                &Value::Object(rest),
            )
            .await?;
            out.push(UndoRecord {
                record_id: d.record_id,
                table_id: d.table_id,
                op: UndoOp::Reverted,
                version: 0,
            });
        }
    }
    crate::capture::set_write_context(&mut tx, &ctx).await?;
    links::check_dirty_tx(&mut tx, records::access_of(&ctx)).await?;

    // 返回全部实际回填行的最终版本（含摘链后补回的连带行），仅主边参与连续撤销链。
    let versions: HashMap<Uuid, i32> = sqlx::query_as::<_, (Uuid, i32)>(
        "SELECT id, version FROM mt_data.record WHERE id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?
    .into_iter()
    .collect();
    for r in &mut out {
        r.version = *versions
            .get(&r.record_id)
            .ok_or_else(|| AppError::internal("回填后的记录不见了"))?;
    }
    for d in details.iter().filter(|d| !d.is_cascade) {
        let Some(v) = versions.get(&d.record_id) else {
            return Err(AppError::internal("回填后的记录不见了"));
        };
        sqlx::query(
            "UPDATE mt_meta.undo_detail SET undo_version = $3 WHERE action_id = $1 AND seq = $2",
        )
        .bind(txn_id)
        .bind(d.seq)
        .bind(v)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }
    let result = UndoResult {
        transaction_id: txn_id,
        undone_at: time::now_ms(),
        records: out,
    };
    let stored = serde_json::to_value(&result)
        .map_err(|e| AppError::internal("序列化撤销结果失败").with_source(e))?;
    sqlx::query(
        "UPDATE mt_meta.undo_action SET undone_at = $2, undone_by = $3, undo_result = $4 WHERE id = $1",
    )
    .bind(txn_id)
    .bind(result.undone_at)
    .bind(actor.user_id)
    .bind(stored)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(result)
}

async fn current_data(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<(i32, Map<String, Value>), AppError> {
    let row =
        sqlx::query_as::<_, (i32, Value)>("SELECT version, data FROM mt_data.record WHERE id = $1")
            .bind(id)
            .fetch_one(&mut **tx)
            .await
            .map_err(db_error)?;
    Ok((row.0, row.1.as_object().cloned().unwrap_or_default()))
}

/// 连续撤销链：从写后版本出发，每一步都是本人已撤销的明细（有 undo_version）接到当前版本。
/// 中间夹了一次别人的写入（哪怕是别人的撤销）→ 接不上 → 不允许继续回退。
async fn chain_ok(
    tx: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
    record_id: Uuid,
    post_version: i32,
    current: i32,
) -> Result<bool, AppError> {
    if post_version == current {
        return Ok(true);
    }
    let mut v = post_version;
    for _ in 0..UNDO_CHAIN_MAX {
        let next: Option<i32> = sqlx::query_scalar(
            "SELECT d.undo_version
             FROM mt_meta.undo_detail d
             JOIN mt_meta.undo_action a ON a.id = d.action_id
             WHERE d.record_id = $1 AND d.pre_version = $2 AND d.undo_version > $2
               AND a.undone_at IS NOT NULL AND a.user_id = $3
             ORDER BY d.undo_version DESC LIMIT 1",
        )
        .bind(record_id)
        .bind(v)
        .bind(user_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?;
        let Some(next) = next else {
            return Ok(false);
        };
        if next >= current {
            return Ok(next == current);
        }
        v = next;
    }
    Ok(false)
}

const UNDO_CHAIN_MAX: usize = 100;

/// 附件登记行：(id, table_id, attached_record_id, deleted_at)。
type FileRow = (Uuid, Uuid, Option<Uuid>, Option<DateTime<Utc>>);

fn is_empty_value(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Array(a)) => a.is_empty(),
        Some(_) => false,
    }
}

/// 镜像行的值比较：键缺失、null、空数组算同一个"空"（连带摘链接时键会被整个去掉）。
fn same(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x == y,
        (None, None) => true,
        (x, y) => is_empty_value(x) && is_empty_value(y),
    }
}

fn link_ids(v: Option<&Value>) -> Vec<Uuid> {
    let Some(v) = v else {
        return Vec::new();
    };
    match v {
        Value::String(s) => Uuid::parse_str(s).into_iter().collect(),
        Value::Array(items) => items
            .iter()
            .filter_map(|i| i.as_str())
            .filter_map(|s| Uuid::parse_str(s).ok())
            .collect(),
        _ => Vec::new(),
    }
}

fn incompatible(record_id: Uuid, e: AppError) -> AppError {
    let details = e.details.as_ref();
    let field_id = details
        .and_then(|m| {
            m["fieldIds"][0]
                .as_str()
                .or_else(|| m["fieldId"].as_str())
                .or_else(|| m["field"].as_str()?.strip_prefix("data."))
        })
        .and_then(|s| Uuid::parse_str(s).ok());
    let reason = match e.code {
        ErrorCode::RequiredNullValues => "required_field",
        ErrorCode::FieldInvalidated => "link_target_gone",
        _ => "field_type_changed",
    };
    conflict(
        reason,
        format!("历史值不符合当前字段约束，不能撤销：{}", e.message),
        Some(record_id),
        field_id,
    )
}

async fn check_references(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
    record_id: Uuid,
    f: &FieldDef,
    before: Option<&Value>,
    restoring: &[Uuid],
) -> Result<(), AppError> {
    if f.ty.is_link() {
        let targets = link_ids(before);
        if !targets.is_empty() {
            let target_table = f
                .link_options()
                .ok_or_else(|| AppError::internal("关联配置无效"))?
                .0;
            let live: i64 = sqlx::query_scalar(
                            "SELECT count(*) FROM mt_data.record
                             WHERE id = ANY($1) AND table_id = $2 AND (deleted_at IS NULL OR id=ANY($3))",
                        )
                        .bind(&targets)
                        .bind(target_table)
                        .bind(restoring)
                        .fetch_one(&mut **tx)
                        .await
                        .map_err(db_error)?;
            if live as usize != targets.len() {
                return Err(conflict(
                    "link_target_gone",
                    "要回填的关联目标已不在，不能撤销",
                    Some(record_id),
                    Some(f.id),
                ));
            }
        }
    }
    if f.ty.is_file() {
        let files = mt_core::file::file_ids(before.unwrap_or(&Value::Null));
        if !files.is_empty() {
            let rows: Vec<FileRow> = sqlx::query_as(
                "SELECT id, table_id, attached_record_id, deleted_at
                                 FROM mt_meta.file WHERE id = ANY($1)",
            )
            .bind(&files)
            .fetch_all(&mut **tx)
            .await
            .map_err(db_error)?;
            for id in &files {
                let ok = rows.iter().any(|(fid, table, attached, deleted)| {
                    fid == id
                        && *table == table_id
                        && deleted.is_none()
                        && attached.is_none_or(|a| a == record_id)
                });
                if !ok {
                    return Err(conflict(
                        "attachment_gone",
                        "回填要用的附件已被清理，不能撤销",
                        Some(record_id),
                        Some(f.id),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// 校验一条明细，决定回放时对它做什么。
async fn plan_detail(
    tx: &mut Transaction<'_, Postgres>,
    d: &Detail,
    cur: &HashMap<Uuid, CurRow>,
    schemas: &BTreeMap<Uuid, TableSchema>,
    scope: &Scope,
    user_id: Uuid,
    restoring: &[Uuid],
) -> Result<Step, AppError> {
    let Some(row) = cur.get(&d.record_id) else {
        return Err(conflict(
            "record_gone",
            "有记录已被彻底删除，不能撤销",
            Some(d.record_id),
            None,
        ));
    };
    let op = Op::parse(&d.op).ok_or_else(|| AppError::internal("撤销明细的操作类型无法识别"))?;
    let sc = scope.table(row.table_id);
    let schema = &schemas[&row.table_id];
    if d.is_cascade {
        if op != Op::Update {
            return Err(conflict(
                "cascade_op",
                "连带变更的类型不支持撤销",
                Some(d.record_id),
                None,
            ));
        }
        // 对端进了回收站：它的入链按 D4 本来就不恢复，跳过
        if row.deleted_at.is_some() {
            return Ok(Step::Skip);
        }
        let (Some(before), Some(after)) = (
            d.before.as_ref().and_then(Value::as_object),
            d.after.as_ref().and_then(Value::as_object),
        ) else {
            return Ok(Step::Skip);
        };
        let keyed = row.keyed();
        let mut keys: Vec<&String> = before.keys().chain(after.keys()).collect();
        keys.sort();
        keys.dedup();
        let mut patch = Map::new();
        for key in keys {
            let (bv, av) = (before.get(key), after.get(key));
            if same(bv, av) {
                continue;
            }
            let Some(f) = schema.fields.iter().find(|f| f.key == *key) else {
                continue;
            };
            let cv = keyed.get(key);
            if same(cv, bv) {
                continue;
            }
            if !same(cv, av) {
                return Err(conflict(
                    "link_changed",
                    "关联对端已被别人改过，不能自动回填",
                    Some(d.record_id),
                    Some(f.id),
                ));
            }
            patch.insert(f.id.to_string(), bv.cloned().unwrap_or(Value::Null));
        }
        if patch.is_empty() {
            return Ok(Step::Skip);
        }
        sc.check_write(&Value::Object(patch.clone()))?;
        mt_core::record::normalize_write(schema, &Value::Object(patch.clone()), Some(&keyed))
            .map_err(|e| incompatible(d.record_id, e))?;
        return Ok(Step::Mirror(patch));
    }

    let current = row.version;
    let unchanged = current == d.post_version
        || chain_ok(tx, user_id, d.record_id, d.post_version, current).await?;
    // 撤销链之外的特例（撤销新增）：改过又撤回之后，记录内容与新增时一模一样也算没变
    let same_as_created = changes_of(
        schema,
        d.after.as_ref().and_then(Value::as_object),
        Some(&row.keyed()),
    )
    .is_empty();
    match op {
        Op::Insert => {
            if row.deleted_at.is_some() {
                return Err(conflict(
                    "record_deleted",
                    "新增的记录已被删除，不能撤销新增",
                    Some(d.record_id),
                    None,
                ));
            }
            if !unchanged && !same_as_created {
                return Err(conflict(
                    "version_changed",
                    "记录在新增之后又被改过，不能撤销新增",
                    Some(d.record_id),
                    None,
                ));
            }
            sc.check_write(d.after.as_ref().unwrap_or(&Value::Null))?;
            Ok(Step::Remove)
        }
        Op::Delete => {
            if row.deleted_at.is_none() {
                return Err(conflict(
                    "record_restored",
                    "记录已被别人从回收站恢复，不能再撤销删除",
                    Some(d.record_id),
                    None,
                ));
            }
            if !unchanged {
                return Err(conflict(
                    "version_changed",
                    "记录在删除之后又被改过，不能撤销删除",
                    Some(d.record_id),
                    None,
                ));
            }
            sc.check_write(d.before.as_ref().unwrap_or(&Value::Null))?;
            let keyed = row.keyed();
            crate::trash::validate_restored(schema, &keyed)
                .map_err(|e| incompatible(d.record_id, e))?;
            for field in &schema.fields {
                check_references(
                    tx,
                    row.table_id,
                    d.record_id,
                    field,
                    keyed.get(&field.key),
                    restoring,
                )
                .await?;
            }
            let before = d.before.as_ref().and_then(Value::as_object);
            for field in schema.fields.iter().filter(|f| f.is_unique) {
                let value = before.and_then(|data| data.get(&field.key));
                if is_empty_value(value) {
                    continue;
                }
                let duplicate: Option<Uuid> = sqlx::query_scalar(
                    "SELECT id FROM mt_data.record
                     WHERE table_id = $1 AND deleted_at IS NULL AND id <> $2
                       AND data -> ($3::text) = $4::jsonb
                     LIMIT 1",
                )
                .bind(row.table_id)
                .bind(d.record_id)
                .bind(&field.key)
                .bind(value.unwrap_or(&Value::Null))
                .fetch_optional(&mut **tx)
                .await
                .map_err(db_error)?;
                if duplicate.is_some() {
                    return Err(conflict(
                        "unique_conflict",
                        "恢复会与现有记录的唯一值冲突，不能撤销",
                        Some(d.record_id),
                        Some(field.id),
                    ));
                }
            }
            Ok(Step::Restore)
        }
        Op::Update => {
            if row.deleted_at.is_some() {
                return Err(conflict(
                    "record_deleted",
                    "要回填的记录已在回收站里",
                    Some(d.record_id),
                    None,
                ));
            }
            if !unchanged {
                return Err(conflict(
                    "version_changed",
                    "记录在这次修改之后又被改过，不能撤销",
                    Some(d.record_id),
                    None,
                ));
            }
            let changes: Vec<Change> = match &d.changes {
                Some(Value::Null) | None => Vec::new(),
                Some(v) => serde_json::from_value::<Vec<Change>>(v.clone())
                    .map_err(|e| AppError::internal("撤销明细解析失败").with_source(e))?,
            };
            let patch = patch_of(&changes);
            sc.check_write(&Value::Object(patch.clone()))?;
            for c in &changes {
                let Some(f) = schema.get(c.field_id) else {
                    return Err(conflict(
                        "field_deleted",
                        "这次修改涉及的字段已被删除，不能撤销",
                        Some(d.record_id),
                        Some(c.field_id),
                    ));
                };
                if f.invalidated {
                    return Err(conflict(
                        "field_deleted",
                        "这次修改涉及的字段已被删除，不能撤销",
                        Some(d.record_id),
                        Some(f.id),
                    ));
                }
                if f.ty.as_str() != c.field_type {
                    return Err(conflict(
                        "field_type_changed",
                        "这次修改涉及的字段类型已变化，不能撤销",
                        Some(d.record_id),
                        Some(f.id),
                    ));
                }
                let before = patch.get(&f.id.to_string());
                if f.is_required && is_empty_value(before) {
                    return Err(conflict(
                        "required_field",
                        "回填会清空必填字段，不能撤销",
                        Some(d.record_id),
                        Some(f.id),
                    ));
                }
                if f.is_unique && !is_empty_value(before) {
                    let dup: Option<Uuid> = sqlx::query_scalar(
                        "SELECT id FROM mt_data.record
                         WHERE table_id = $1 AND deleted_at IS NULL AND id <> $2
                           AND data -> ($3::text) = $4::jsonb
                         LIMIT 1",
                    )
                    .bind(row.table_id)
                    .bind(d.record_id)
                    .bind(&f.key)
                    .bind(before)
                    .fetch_optional(&mut **tx)
                    .await
                    .map_err(db_error)?;
                    if dup.is_some() {
                        return Err(conflict(
                            "unique_conflict",
                            "回填的值与现有记录重复，不能撤销",
                            Some(d.record_id),
                            Some(f.id),
                        ));
                    }
                }
                check_references(tx, row.table_id, d.record_id, f, before, restoring).await?;
            }
            if patch.is_empty() {
                return Ok(Step::Skip);
            }
            let patch = Value::Object(patch);
            mt_core::record::normalize_write(schema, &patch, Some(&row.keyed()))
                .map_err(|e| incompatible(d.record_id, e))?;
            Ok(Step::Revert(patch))
        }
    }
}

/// 到期清理：超过时限的动作连同明细一起删（明细外键级联）。
pub async fn prune(data: &PgPool, before: DateTime<Utc>) -> Result<u64, AppError> {
    let n = sqlx::query("DELETE FROM mt_meta.undo_action WHERE created_at < $1")
        .bind(before)
        .execute(data)
        .await
        .map_err(db_error)?
        .rows_affected();
    Ok(n)
}
