//! 变更历史（L2）与事件流（L3）的落表、读取与过期清理（技术方案 §5、D9；合同 docs/API-M3.md §1）。
//!
//! 写入路径：记录上的触发器把整行写进 `mt_meta.capture_buffer` → [drain_once] 取一批，
//! 在事务外算出字段级 diff，写成 `record_revision`（+ `_field`）与 `change_event`，再删掉这一批缓冲。
//! 「删缓冲」与「写历史」在同一个事务里：中途崩溃整批回滚、下一轮重来（至少一次）；
//! 两张目标表都以缓冲行 id 为主键，重来也不会写重。
//!
//! 坏行永远不能堵住队列：单行解析失败只记日志并丢弃（这一行的历史就没了，但不影响别的行）；
//! 只有数据库错误才回滚、等下一轮。

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use mt_core::error::AppError;
use mt_core::history::{
    ActorKind, ActorRef, ChangeEvent, Cursor, FieldChange, Op, Revision, RowSnapshot, diff,
};
use mt_core::record::{Record, TableSchema};
use mt_core::scope::Scope;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::db_error;
use crate::tables::load_schema_tx;

/// drain 一轮最多取多少行缓冲。
pub const DRAIN_BATCH: i64 = 200;
/// 变更历史默认保留 24 个月（说明书 §2.15）；MT_HISTORY_RETENTION_DAYS 可调。
pub const DEFAULT_REVISION_RETENTION_DAYS: i64 = 730;
/// 事件流默认保留 7 天；MT_EVENT_RETENTION_DAYS 可调。
pub const DEFAULT_EVENT_RETENTION_DAYS: i64 = 7;
/// 过期清理一条语句最多删多少行（删多了长时间持锁；没删完下一轮接着删）。
const PRUNE_BATCH: i64 = 5000;

// ───────────── drain ─────────────

/// 取一批缓冲并删掉（同一语句里完成）。FOR UPDATE SKIP LOCKED：多个实例同时跑也不会拿到同一行。
const CLAIM_SQL: &str = "WITH batch AS (
    SELECT * FROM mt_meta.capture_buffer ORDER BY occurred_at LIMIT $1 FOR UPDATE SKIP LOCKED
)
DELETE FROM mt_meta.capture_buffer b USING batch WHERE b.id = batch.id
RETURNING batch.id, batch.table_id, batch.record_id, batch.op, batch.actor_id, batch.actor_kind,
          batch.is_cascade, batch.bulk_id, batch.source, batch.before, batch.after, batch.occurred_at";

#[derive(Debug, sqlx::FromRow)]
struct CaptureRow {
    id: Uuid,
    table_id: Uuid,
    record_id: Uuid,
    op: String,
    actor_id: Option<Uuid>,
    actor_kind: String,
    is_cascade: bool,
    bulk_id: Option<Uuid>,
    source: Option<Value>,
    before: Option<Value>,
    after: Option<Value>,
    occurred_at: DateTime<Utc>,
}

/// 一批变更头。并列的数组 → 一条 `unnest` 插入。
#[derive(Default)]
struct Revisions {
    id: Vec<Uuid>,
    table_id: Vec<Uuid>,
    record_id: Vec<Uuid>,
    op: Vec<String>,
    version: Vec<i32>,
    actor_id: Vec<Option<Uuid>>,
    actor_kind: Vec<String>,
    is_cascade: Vec<bool>,
    bulk_id: Vec<Option<Uuid>>,
    at: Vec<DateTime<Utc>>,
}

/// 一批字段明细。
#[derive(Default)]
struct Fields {
    revision_id: Vec<Uuid>,
    field_id: Vec<Uuid>,
    name: Vec<String>,
    ty: Vec<String>,
    position: Vec<i64>,
    before: Vec<Option<Value>>,
    after: Vec<Option<Value>>,
}

/// 一批事件。
#[derive(Default)]
struct Events {
    id: Vec<Uuid>,
    table_id: Vec<Uuid>,
    record_id: Vec<Uuid>,
    op: Vec<String>,
    actor_id: Vec<Option<Uuid>>,
    actor_kind: Vec<String>,
    is_cascade: Vec<bool>,
    bulk_id: Vec<Option<Uuid>>,
    source: Vec<Option<Value>>,
    changed: Vec<Value>,
    before: Vec<Option<Value>>,
    after: Vec<Option<Value>>,
    at: Vec<DateTime<Utc>>,
}

/// 消费一轮缓冲：取最多 `limit` 行，写成历史与事件流。返回这一轮取到的行数（含被丢弃的坏行）。
///
/// 调用方（mt-worker）循环调它；返回值小于 limit 说明缓冲空了。
pub async fn drain_once(meta: &PgPool, limit: i64, tz: Tz) -> Result<usize, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let rows: Vec<CaptureRow> = sqlx::query_as(CLAIM_SQL)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    if rows.is_empty() {
        tx.commit().await.map_err(db_error)?;
        return Ok(0);
    }

    // 一批里通常只有一两张表：按表取一次字段清单
    let mut schemas: HashMap<Uuid, TableSchema> = HashMap::new();
    let (mut revs, mut flds, mut evts) =
        (Revisions::default(), Fields::default(), Events::default());
    let mut kept = 0usize;
    // 关注这条记录的人要收「被改了」（合同 API-M4 §6.2）：与写历史同一批、同一事务
    let mut notices: Vec<crate::comments::ChangeNotice> = Vec::new();
    for row in &rows {
        let schema = match schemas.entry(row.table_id) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(load_schema_tx(&mut tx, row.table_id).await?)
            }
        };
        // 坏行丢弃、好行照写：不能让一行坏数据把整条队列堵死
        match plan(row, schema, &mut revs, &mut flds, &mut evts, &mut notices) {
            Ok(true) => kept += 1,
            Ok(false) => {}
            Err(e) => tracing::error!(revision = %row.id, error = %e, "变更缓冲行无法解析，已丢弃"),
        }
    }
    if kept > 0 {
        insert_revisions(&mut tx, &revs, &flds).await?;
        insert_events(&mut tx, &evts).await?;
        // 事件 → 出站 Webhook 的待投递记录：同一事务，不丢事件（合同 API-M3 §3.1）
        let fanned = crate::webhooks::fan_out_tx(&mut tx, &evts.id).await?;
        if fanned > 0 {
            tracing::debug!(events = evts.id.len(), deliveries = fanned, "webhook 扇出");
        }
        // 事件 → 自动化的候选运行，带 condition 的当场按 after / before 求一次（合同 API-M3 §4.2）
        let queued = crate::automations::fan_out_tx(&mut tx, &evts.id).await?;
        let dropped = crate::automations::prune_unmatched_tx(&mut tx, &evts.id, tz).await?;
        if queued > 0 {
            tracing::debug!(events = evts.id.len(), runs = queued, dropped, "自动化扇出");
        }
    }
    let notified = crate::comments::notify_watchers_tx(&mut tx, &notices).await?;
    tx.commit().await.map_err(db_error)?;
    if !notified.is_empty() {
        crate::notifications::notify_users(meta, notified).await;
    }
    Ok(rows.len())
}

/// 把一行缓冲翻成要写的数组。返回 false = 这次写没有任何可见变化，不留。
fn plan(
    row: &CaptureRow,
    schema: &TableSchema,
    revs: &mut Revisions,
    flds: &mut Fields,
    evts: &mut Events,
    notices: &mut Vec<crate::comments::ChangeNotice>,
) -> Result<bool, AppError> {
    // 表已经删了（字段全部软删）或还没有字段：没有人会看它的历史
    if schema.fields.is_empty() {
        return Ok(false);
    }
    let op =
        Op::parse(&row.op).ok_or_else(|| AppError::internal(format!("未知的 op：{}", row.op)))?;
    ActorKind::parse(&row.actor_kind)
        .ok_or_else(|| AppError::internal(format!("未知的 actor_kind：{}", row.actor_kind)))?;
    let before = row.before.as_ref().map(RowSnapshot::from_row).transpose()?;
    let after = row.after.as_ref().map(RowSnapshot::from_row).transpose()?;
    let changes: Vec<FieldChange> = diff(schema, before.as_ref(), after.as_ref());
    // 触发器只在数据或软删标记变化时才写缓冲；走到这里 diff 为空，说明这次写对外没有可见变化
    // （比如只动了已删字段的残留键）。修改不留；新增 / 删除是事件，照留
    if op == Op::Update && changes.is_empty() {
        return Ok(false);
    }
    let head = after
        .as_ref()
        .or(before.as_ref())
        .expect("insert / delete 至少有一侧");

    revs.id.push(row.id);
    revs.table_id.push(row.table_id);
    revs.record_id.push(row.record_id);
    revs.op.push(row.op.clone());
    revs.version.push(head.version);
    revs.actor_id.push(row.actor_id);
    revs.actor_kind.push(row.actor_kind.clone());
    revs.is_cascade.push(row.is_cascade);
    revs.bulk_id.push(row.bulk_id);
    revs.at.push(row.occurred_at);

    for c in &changes {
        let f = schema.get(c.field_id).expect("diff 只产出表里现有的字段");
        flds.revision_id.push(row.id);
        flds.field_id.push(f.id);
        flds.name.push(f.name.clone());
        flds.ty.push(f.ty.as_str().to_string());
        flds.position.push(f.position);
        flds.before.push(c.before.clone());
        flds.after.push(c.after.clone());
    }

    evts.id.push(row.id);
    evts.table_id.push(row.table_id);
    evts.record_id.push(row.record_id);
    evts.op.push(row.op.clone());
    evts.actor_id.push(row.actor_id);
    evts.actor_kind.push(row.actor_kind.clone());
    evts.is_cascade.push(row.is_cascade);
    evts.bulk_id.push(row.bulk_id);
    evts.source.push(row.source.clone());
    evts.changed.push(
        serde_json::to_value(changes.iter().map(|c| c.field_id).collect::<Vec<_>>())
            .expect("uuid 数组一定能序列化"),
    );
    // 已删的快照对外不存在：删除事件 before = 记录、after = 空；恢复事件反过来
    evts.before.push(
        before
            .as_ref()
            .filter(|b| !b.deleted)
            .map(record_json(schema)),
    );
    evts.after.push(
        after
            .as_ref()
            .filter(|a| !a.deleted)
            .map(record_json(schema)),
    );
    evts.at.push(row.occurred_at);
    // 别人改了 / 删了关注的记录 → 通知（系统连带的改动不算；插入不算，那是「新记录」；
    // 撤销写入不算——那是关注者自己刚才的操作，合同 C1）
    if op != Op::Insert && !row.is_cascade && mt_core::undo::undo_of(row.source.as_ref()).is_none()
    {
        let title = head
            .to_record(schema)
            .pipe(|r| crate::comments::record_title(schema, &r));
        notices.push(crate::comments::ChangeNotice {
            table_id: row.table_id,
            record_id: row.record_id,
            actor_id: row.actor_id,
            actor_kind: ActorKind::parse(&row.actor_kind).expect("上面已经校验过"),
            title,
            deleted: op == Op::Delete,
            changes: changes
                .iter()
                .map(|c| {
                    let f = schema.get(c.field_id).expect("diff 只产出表里现有的字段");
                    (
                        f.name.clone(),
                        c.before
                            .as_ref()
                            .map(crate::comments::plain_text)
                            .unwrap_or_else(|| "(空)".into()),
                        c.after
                            .as_ref()
                            .map(crate::comments::plain_text)
                            .unwrap_or_else(|| "(空)".into()),
                    )
                })
                .collect(),
        });
    }
    Ok(true)
}

/// 小工具：给值套一个函数（上面算标题用）。
trait Pipe: Sized {
    fn pipe<T>(self, f: impl FnOnce(Self) -> T) -> T {
        f(self)
    }
}
impl<T> Pipe for T {}

fn record_json(schema: &TableSchema) -> impl Fn(&RowSnapshot) -> Value + '_ {
    |s| serde_json::to_value(s.to_record(schema)).unwrap_or(Value::Null)
}

async fn insert_revisions(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    r: &Revisions,
    f: &Fields,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO mt_meta.record_revision
            (id, table_id, record_id, op, version, actor_id, actor_kind, is_cascade, bulk_id, occurred_at)
         SELECT * FROM unnest($1::uuid[], $2::uuid[], $3::uuid[], $4::text[], $5::int4[], $6::uuid[],
                              $7::text[], $8::bool[], $9::uuid[], $10::timestamptz[])
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(&r.id)
    .bind(&r.table_id)
    .bind(&r.record_id)
    .bind(&r.op)
    .bind(&r.version)
    .bind(&r.actor_id)
    .bind(&r.actor_kind)
    .bind(&r.is_cascade)
    .bind(&r.bulk_id)
    .bind(&r.at)
    .execute(&mut **tx)
    .await
    .map(|_| ())
    .map_err(db_error)?;
    if f.revision_id.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO mt_meta.record_revision_field
            (revision_id, field_id, field_name, field_type, position, before, after)
         SELECT * FROM unnest($1::uuid[], $2::uuid[], $3::text[], $4::text[], $5::int8[],
                              $6::jsonb[], $7::jsonb[])
         ON CONFLICT (revision_id, field_id) DO NOTHING",
    )
    .bind(&f.revision_id)
    .bind(&f.field_id)
    .bind(&f.name)
    .bind(&f.ty)
    .bind(&f.position)
    .bind(&f.before)
    .bind(&f.after)
    .execute(&mut **tx)
    .await
    .map(|_| ())
    .map_err(db_error)
}

async fn insert_events(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    e: &Events,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO mt_meta.change_event
            (id, table_id, record_id, op, actor_id, actor_kind, is_cascade, bulk_id, source,
             changed_field_ids, before, after, occurred_at)
         SELECT u.id, u.table_id, u.record_id, u.op, u.actor_id, u.actor_kind, u.is_cascade, u.bulk_id,
                u.source,
                (SELECT COALESCE(array_agg(y::uuid), '{}'::uuid[]) FROM jsonb_array_elements_text(u.changed) y),
                u.before, u.after, u.at
         FROM unnest($1::uuid[], $2::uuid[], $3::uuid[], $4::text[], $5::uuid[], $6::text[],
                     $7::bool[], $8::uuid[], $9::jsonb[], $10::jsonb[], $11::jsonb[], $12::jsonb[],
                     $13::timestamptz[])
              AS u(id, table_id, record_id, op, actor_id, actor_kind, is_cascade, bulk_id, source,
                   changed, before, after, at)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(&e.id)
    .bind(&e.table_id)
    .bind(&e.record_id)
    .bind(&e.op)
    .bind(&e.actor_id)
    .bind(&e.actor_kind)
    .bind(&e.is_cascade)
    .bind(&e.bulk_id)
    .bind(&e.source)
    .bind(&e.changed)
    .bind(&e.before)
    .bind(&e.after)
    .bind(&e.at)
    .execute(&mut **tx)
    .await
    .map(|_| ())
    .map_err(db_error)
}

// ───────────── 读 ─────────────

/// 历史接口的查询参数（合同 §1.1）。
#[derive(Debug, Clone)]
pub struct HistoryQuery {
    pub limit: i64,
    pub cursor: Option<Cursor>,
    pub op: Option<Op>,
    pub field_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct RevisionPage {
    pub revisions: Vec<Revision>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, sqlx::FromRow)]
struct RevisionRow {
    id: Uuid,
    record_id: Uuid,
    op: String,
    version: i32,
    actor_id: Option<Uuid>,
    actor_kind: String,
    is_cascade: bool,
    bulk_id: Option<Uuid>,
    occurred_at: DateTime<Utc>,
    actor_name: Option<String>,
    fields: Value,
}

fn actor_of(id: Option<Uuid>, kind: &str, name: Option<String>) -> Result<ActorRef, AppError> {
    Ok(ActorRef {
        id,
        kind: ActorKind::parse(kind)
            .ok_or_else(|| AppError::internal(format!("未知的 actor_kind：{kind}")))?,
        name,
    })
}

/// 一条记录的变更历史，最新的在前（合同 §1.1）。记录不存在或没有历史都是空列表。
pub async fn record_revisions(
    meta: &PgPool,
    record_id: Uuid,
    q: &HistoryQuery,
) -> Result<RevisionPage, AppError> {
    record_revisions_in(meta, record_id, q, &Scope::all()).await
}

/// 带权限范围的变更历史（合同 API-M4 §3）：明细里抹掉不可见字段；
/// 按不可见字段筛选时直接空。记录本身看不看得见由调用方用 [crate::records::get_in] 判。
pub async fn record_revisions_in(
    meta: &PgPool,
    record_id: Uuid,
    q: &HistoryQuery,
    scope: &Scope,
) -> Result<RevisionPage, AppError> {
    if q.field_id.is_some_and(|f| scope.hides(f)) {
        return Ok(RevisionPage {
            revisions: Vec::new(),
            next_cursor: None,
        });
    }
    let rows: Vec<RevisionRow> = sqlx::query_as(
        "SELECT r.id, r.record_id, r.op, r.version, r.actor_id, r.actor_kind, r.is_cascade,
                r.bulk_id, r.occurred_at, u.name AS actor_name,
                COALESCE((
                    SELECT jsonb_agg(jsonb_build_object(
                               'fieldId', rf.field_id, 'name', rf.field_name, 'type', rf.field_type,
                               'before', rf.before, 'after', rf.after) ORDER BY rf.position)
                    FROM mt_meta.record_revision_field rf WHERE rf.revision_id = r.id
                ), '[]'::jsonb) AS fields
         FROM mt_meta.record_revision r
         LEFT JOIN mt_meta.app_user u ON u.id = r.actor_id
         WHERE r.record_id = $1
           AND ($2::timestamptz IS NULL OR (r.occurred_at, r.id) < ($2, $3::uuid))
           AND ($4::text IS NULL OR r.op = $4)
           AND ($5::uuid IS NULL OR EXISTS (
                   SELECT 1 FROM mt_meta.record_revision_field rf
                   WHERE rf.revision_id = r.id AND rf.field_id = $5))
         ORDER BY r.occurred_at DESC, r.id DESC
         LIMIT $6 + 1",
        // 多取一行才知道后面到底还有没有：最后一页不给 nextCursor
    )
    .bind(record_id)
    .bind(q.cursor.map(|c| c.at))
    .bind(q.cursor.map(|c| c.id))
    .bind(q.op.map(|op| op.as_str()))
    .bind(q.field_id)
    .bind(q.limit)
    .fetch_all(meta)
    .await
    .map_err(db_error)?;

    let has_more = rows.len() as i64 > q.limit;
    let mut rows = rows;
    rows.truncate(q.limit as usize);
    let mut revisions = Vec::with_capacity(rows.len());
    for r in &rows {
        revisions.push(Revision {
            id: r.id,
            record_id: r.record_id,
            op: Op::parse(&r.op)
                .ok_or_else(|| AppError::internal(format!("未知的 op：{}", r.op)))?,
            version: r.version,
            actor: actor_of(r.actor_id, &r.actor_kind, r.actor_name.clone())?,
            is_cascade: r.is_cascade,
            bulk_id: r.bulk_id,
            occurred_at: r.occurred_at,
            fields: serde_json::from_value(r.fields.clone())
                .map_err(|e| AppError::internal("变更明细损坏").with_source(e))?,
        });
    }
    if !scope.hidden.is_empty() {
        for r in &mut revisions {
            r.fields.retain(|f| !scope.hides(f.field_id));
        }
    }
    let next_cursor = if has_more {
        rows.last().map(|r| {
            Cursor {
                at: r.occurred_at,
                id: r.id,
            }
            .encode()
        })
    } else {
        None
    };
    Ok(RevisionPage {
        revisions,
        next_cursor,
    })
}

/// 事件流接口的查询参数（合同 §1.2）。
#[derive(Debug, Clone)]
pub struct EventsQuery {
    pub limit: i64,
    pub since: Option<Cursor>,
    pub ops: Option<Vec<Op>>,
}

#[derive(Debug, Clone)]
pub struct EventPage {
    pub events: Vec<ChangeEvent>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, sqlx::FromRow)]
struct EventRow {
    id: Uuid,
    record_id: Uuid,
    op: String,
    actor_id: Option<Uuid>,
    actor_kind: String,
    is_cascade: bool,
    bulk_id: Option<Uuid>,
    source: Option<Value>,
    changed_field_ids: Vec<Uuid>,
    before: Option<Value>,
    after: Option<Value>,
    occurred_at: DateTime<Utc>,
    actor_name: Option<String>,
}

/// 一张表的事件流，按发生顺序（合同 §1.2）。只保留 7 天；表不存在或没有事件都是空列表。
pub async fn table_events(
    meta: &PgPool,
    table_id: Uuid,
    q: &EventsQuery,
) -> Result<EventPage, AppError> {
    fetch_events(meta, table_id, q).await
}

/// 带权限范围的事件流（合同 API-M4 §3）：记录此刻不满足行级条件的（含已删的）不出现，
/// 快照与变更字段里抹掉不可见字段。注意是在取出一页之后再过滤，所以有行级条件时某页可能偏短。
pub async fn table_events_in(
    meta: &PgPool,
    data: &PgPool,
    table_id: Uuid,
    q: &EventsQuery,
    scope: &Scope,
    tz: Tz,
) -> Result<EventPage, AppError> {
    if scope.no_rows {
        return Ok(EventPage {
            events: Vec::new(),
            next_cursor: None,
        });
    }
    let mut page = fetch_events(meta, table_id, q).await?;
    trim_events(meta, Some(data), table_id, &mut page.events, scope, tz).await?;
    Ok(page)
}

async fn fetch_events(
    meta: &PgPool,
    table_id: Uuid,
    q: &EventsQuery,
) -> Result<EventPage, AppError> {
    let rows: Vec<EventRow> = sqlx::query_as(
        "SELECT e.id, e.record_id, e.op, e.actor_id, e.actor_kind, e.is_cascade, e.bulk_id, e.source,
                e.changed_field_ids, e.before, e.after, e.occurred_at, u.name AS actor_name
         FROM mt_meta.change_event e
         LEFT JOIN mt_meta.app_user u ON u.id = e.actor_id
         WHERE e.table_id = $1
           AND ($2::timestamptz IS NULL OR (e.occurred_at, e.id) > ($2, $3::uuid))
           AND ($4::text[] IS NULL OR e.op = ANY($4::text[]))
         ORDER BY e.occurred_at, e.id
         LIMIT $5 + 1",
    // 多取一行才知道后面到底还有没有：最后一页不给 nextCursor
    )
    .bind(table_id)
    .bind(q.since.map(|c| c.at))
    .bind(q.since.map(|c| c.id))
    .bind(q.ops.as_ref().map(|ops| ops.iter().map(|op| op.as_str().to_string()).collect::<Vec<_>>()))
    .bind(q.limit)
    .fetch_all(meta)
    .await
    .map_err(db_error)?;

    let has_more = rows.len() as i64 > q.limit;
    let mut rows = rows;
    rows.truncate(q.limit as usize);
    let mut events = Vec::with_capacity(rows.len());
    for e in &rows {
        let record = |v: Option<Value>| -> Result<Option<Record>, AppError> {
            v.map(|v| {
                serde_json::from_value(v)
                    .map_err(|err| AppError::internal("事件里的记录损坏").with_source(err))
            })
            .transpose()
        };
        events.push(ChangeEvent {
            id: e.id,
            table_id,
            record_id: e.record_id,
            op: Op::parse(&e.op)
                .ok_or_else(|| AppError::internal(format!("未知的 op：{}", e.op)))?,
            actor: actor_of(e.actor_id, &e.actor_kind, e.actor_name.clone())?,
            is_cascade: e.is_cascade,
            bulk_id: e.bulk_id,
            source: e.source.clone(),
            changed_field_ids: e.changed_field_ids.clone(),
            before: record(e.before.clone())?,
            after: record(e.after.clone())?,
            occurred_at: e.occurred_at,
        });
    }
    let next_cursor = if has_more {
        rows.last().map(|r| {
            Cursor {
                at: r.occurred_at,
                id: r.id,
            }
            .encode()
        })
    } else {
        None
    };
    Ok(EventPage {
        events,
        next_cursor,
    })
}

/// 按权限范围裁一页事件：看不看见的记录的事件去掉，快照与变更字段里抹掉不可见字段。
/// 范围是全部时什么都不做（也就用不着 data 池）。
async fn trim_events(
    meta: &PgPool,
    data: Option<&PgPool>,
    table_id: Uuid,
    events: &mut Vec<ChangeEvent>,
    scope: &Scope,
    tz: Tz,
) -> Result<(), AppError> {
    if scope.is_all() {
        return Ok(());
    }
    let data = data.ok_or_else(|| AppError::internal("带行级范围的事件流需要 data 池"))?;
    let schema = crate::tables::load_schema(meta, table_id).await?;
    let ids: Vec<Uuid> = events.iter().map(|e| e.record_id).collect();
    let visible = crate::records::visible_ids(data, &schema, &ids, scope, tz).await?;
    let hidden = scope.hidden.clone();
    let keep = |e: &mut ChangeEvent| {
        if !visible.contains(&e.record_id) {
            return false;
        }
        if !hidden.is_empty() {
            e.changed_field_ids.retain(|id| !hidden.contains(id));
            for r in [&mut e.before, &mut e.after].into_iter().flatten() {
                scope.strip_record(r);
            }
        }
        true
    };
    events.retain_mut(keep);
    Ok(())
}

// ───────────── 过期清理 ─────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pruned {
    pub revisions: u64,
    pub events: u64,
}

/// 删掉过期历史与事件流，各最多 PRUNE_BATCH 行。调用方按固定间隔循环调，直到删不动为止。
pub async fn prune(
    meta: &PgPool,
    revisions_before: DateTime<Utc>,
    events_before: DateTime<Utc>,
) -> Result<Pruned, AppError> {
    prune_with(meta, revisions_before, events_before, None).await
}

/// 带归档目标的清理（方案 §7）：有目标就先归档再删，写不进去这一批不删。
pub async fn prune_with(
    meta: &PgPool,
    revisions_before: DateTime<Utc>,
    events_before: DateTime<Utc>,
    archiver: Option<&dyn crate::audit::Archiver>,
) -> Result<Pruned, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let expired: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM mt_meta.record_revision WHERE occurred_at < $1 \
         ORDER BY occurred_at LIMIT $2 FOR UPDATE SKIP LOCKED",
    )
    .bind(revisions_before)
    .bind(PRUNE_BATCH)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let revisions = crate::audit::prune_rows(
        &mut tx,
        crate::audit::Chain::RecordRevision,
        "mt_meta.record_revision",
        &expired,
        archiver,
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    let events = sqlx::query(
        "DELETE FROM mt_meta.change_event WHERE id IN (
            SELECT id FROM mt_meta.change_event WHERE occurred_at < $1 LIMIT $2)",
    )
    .bind(events_before)
    .bind(PRUNE_BATCH)
    .execute(meta)
    .await
    .map_err(db_error)?
    .rows_affected();
    Ok(Pruned { revisions, events })
}
