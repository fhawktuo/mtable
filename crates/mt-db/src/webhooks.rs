//! 出站 Webhook（合同 docs/API-M3.md §3）：配置的增改删、投递日志、待发的认领与结果写回。
//!
//! 事件 → 投递记录的扇出在 mt_meta.fan_out_webhooks()（迁移 0005），由 history::drain_once 在事件落表的
//! 同一个事务里调用（[fan_out_tx]）。发送在 mt-worker；这里只管把要发的交给它、把结果记下来。
//! 全部用运行时查询（原因见 dashboards.rs）。

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use mt_core::error::AppError;
use mt_core::field::invalid;
use mt_core::history::{Cursor, Op};
use mt_core::new_id;
use mt_core::record::decode_record;
use mt_core::time;
use mt_core::webhook::{
    DeliveryStatus, MAX_RESPONSE_BODY, Outcome, OutgoingRequest, SecretChange, Webhook,
    WebhookConfig, WebhookDelivery, retry_delay,
};
use serde_json::{Map, Value};
use sqlx::postgres::PgPool;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::error::{db_error, duplicate, not_found};
use crate::tables::load_schema_tx;

const WEBHOOK_COLS: &str = "id, table_id, name, ops, field_ids, url, method, headers, body_template, \
     (secret IS NOT NULL) AS has_secret, retries, active, created_at, updated_at";
const DELIVERY_COLS: &str = "id, webhook_id, event_id, record_id, op, status, attempts, request, \
     response_status, response_body, error, ms, next_attempt_at, created_at, finished_at";
/// 投递日志默认保留多少天（MT_DELIVERY_RETENTION_DAYS）
pub const DEFAULT_DELIVERY_RETENTION_DAYS: i64 = 30;
/// 过期日志一次最多删这么多行
const PRUNE_BATCH: i64 = 5000;
/// sending 超过这么久还没结果 = 发送方挂了，退回 pending
const STALE_SENDING: &str = "interval '2 minutes'";

#[derive(Debug, sqlx::FromRow)]
struct WebhookRow {
    id: Uuid,
    table_id: Uuid,
    name: String,
    ops: Vec<String>,
    field_ids: Option<Vec<Uuid>>,
    url: String,
    method: String,
    headers: Value,
    body_template: Option<String>,
    has_secret: bool,
    retries: i32,
    active: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl WebhookRow {
    fn into_webhook(self) -> Result<Webhook, AppError> {
        let ops = self
            .ops
            .iter()
            .map(|s| {
                Op::parse(s).ok_or_else(|| {
                    AppError::internal(format!("Webhook {} 的 op 非法：{s}", self.id))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let headers: BTreeMap<String, String> =
            serde_json::from_value(self.headers).map_err(|e| {
                AppError::internal(format!("Webhook {} 的 headers 不是对象：{e}", self.id))
            })?;
        Ok(Webhook {
            id: self.id,
            table_id: self.table_id,
            name: self.name,
            ops,
            field_ids: self.field_ids,
            url: self.url,
            method: self.method,
            headers,
            body_template: self.body_template,
            has_secret: self.has_secret,
            retries: self.retries,
            active: self.active,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

pub async fn list(meta: &PgPool, table_id: Uuid) -> Result<Vec<Webhook>, AppError> {
    let sql = format!(
        "SELECT {WEBHOOK_COLS} FROM mt_meta.webhook \
         WHERE table_id = $1 AND deleted_at IS NULL ORDER BY created_at, id"
    );
    sqlx::query_as::<_, WebhookRow>(&sql)
        .bind(table_id)
        .fetch_all(meta)
        .await
        .map_err(db_error)?
        .into_iter()
        .map(WebhookRow::into_webhook)
        .collect()
}

pub async fn get(meta: &PgPool, id: Uuid) -> Result<Webhook, AppError> {
    let sql =
        format!("SELECT {WEBHOOK_COLS} FROM mt_meta.webhook WHERE id = $1 AND deleted_at IS NULL");
    sqlx::query_as::<_, WebhookRow>(&sql)
        .bind(id)
        .fetch_optional(meta)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("Webhook"))?
        .into_webhook()
}

/// 锁 Webhook 行（修改 / 删除 / 发送测试都要先锁住，免得和并发修改交错）。
async fn lock_webhook(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<WebhookRow, AppError> {
    let sql = format!(
        "SELECT {WEBHOOK_COLS} FROM mt_meta.webhook WHERE id = $1 AND deleted_at IS NULL FOR UPDATE"
    );
    sqlx::query_as::<_, WebhookRow>(&sql)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("Webhook"))
}

/// field_ids 必须都是这张表里未删除的字段。
async fn check_fields(
    tx: &mut Transaction<'_, Postgres>,
    table_id: Uuid,
    field_ids: &Option<Vec<Uuid>>,
) -> Result<(), AppError> {
    let Some(ids) = field_ids else {
        return Ok(());
    };
    let schema = load_schema_tx(tx, table_id).await?;
    let unknown: Vec<String> = ids
        .iter()
        .filter(|id| schema.get(**id).is_none())
        .map(|id| id.to_string())
        .collect();
    if !unknown.is_empty() {
        return Err(invalid("fieldIds", "有字段不属于这张表或已删除")
            .with_details(serde_json::json!({ "field": "fieldIds", "unknown": unknown })));
    }
    Ok(())
}

pub async fn create(
    meta: &PgPool,
    table_id: Uuid,
    user: Uuid,
    cfg: WebhookConfig,
) -> Result<Webhook, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    sqlx::query("SELECT id FROM mt_meta.table_def WHERE id = $1 AND deleted_at IS NULL FOR UPDATE")
        .bind(table_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| not_found("表"))?;
    check_fields(&mut tx, table_id, &cfg.field_ids).await?;
    let now = time::now_ms();
    let hook = Webhook {
        id: new_id(),
        table_id,
        name: cfg.name.clone(),
        ops: cfg.ops.clone(),
        field_ids: cfg.field_ids.clone(),
        url: cfg.url.clone(),
        method: cfg.method.clone(),
        headers: cfg.headers.clone(),
        body_template: cfg.body_template.clone(),
        has_secret: matches!(cfg.secret, SecretChange::Set(_)),
        retries: cfg.retries,
        active: cfg.active,
        created_at: now,
        updated_at: now,
    };
    let ops: Vec<String> = cfg.ops.iter().map(|op| op.as_str().to_string()).collect();
    let secret = match &cfg.secret {
        SecretChange::Set(s) => Some(s.clone()),
        _ => None,
    };
    duplicate(
        "name",
        "同一张表下已有同名的 Webhook",
        sqlx::query(
            "INSERT INTO mt_meta.webhook \
             (id, table_id, name, ops, field_ids, url, method, headers, body_template, secret, retries, active, \
              created_by, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $14)",
        )
        .bind(hook.id)
        .bind(table_id)
        .bind(&cfg.name)
        .bind(&ops)
        .bind(&cfg.field_ids)
        .bind(&cfg.url)
        .bind(&cfg.method)
        .bind(serde_json::to_value(&cfg.headers).expect("BTreeMap 一定能序列化"))
        .bind(&cfg.body_template)
        .bind(secret)
        .bind(cfg.retries)
        .bind(cfg.active)
        .bind(user)
        .bind(now)
        .execute(&mut *tx)
        .await,
    )?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::CREATE, crate::audit::target::WEBHOOK)
            .of(Some(hook.id))
            .in_table(table_id)
            .named(hook.name.clone())
            .after(serde_json::json!({ "name": hook.name, "url": hook.url, "hasSecret": hook.has_secret }))
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(hook)
}

/// 监听字段已失效也应允许停用。锁内只更新 active，保留其他配置和密钥。
pub async fn disable(meta: &PgPool, id: Uuid) -> Result<Webhook, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let mut current = lock_webhook(&mut tx, id).await?.into_webhook()?;
    if current.active {
        current.updated_at = time::now_ms();
        sqlx::query("UPDATE mt_meta.webhook SET active=false, updated_at=$2 WHERE id=$1")
            .bind(id)
            .bind(current.updated_at)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        current.active = false;
        crate::audit::log(
            &mut tx,
            crate::audit::entry(crate::audit::action::UPDATE, crate::audit::target::WEBHOOK)
                .of(Some(id))
                .in_table(current.table_id)
                .named(current.name.clone())
                .before(serde_json::json!({"active":true}))
                .after(serde_json::json!({"active":false})),
        )
        .await?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(current)
}

pub async fn patch(meta: &PgPool, id: Uuid, cfg: WebhookConfig) -> Result<Webhook, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let cur = lock_webhook(&mut tx, id).await?;
    check_fields(&mut tx, cur.table_id, &cfg.field_ids).await?;
    let now = time::now_ms();
    let ops: Vec<String> = cfg.ops.iter().map(|op| op.as_str().to_string()).collect();
    // secret：Keep 不碰这一列；Clear 写 NULL；Set 写新值
    let (secret_sql, secret_val): (&str, Option<String>) = match &cfg.secret {
        SecretChange::Keep => ("secret", None),
        SecretChange::Clear => ("NULL", None),
        SecretChange::Set(s) => ("$10", Some(s.clone())),
    };
    let sql = format!(
        "UPDATE mt_meta.webhook SET name = $2, ops = $3, field_ids = $4, url = $5, method = $6, headers = $7, \
         body_template = $8, retries = $9, secret = {secret_sql}, active = $11, updated_at = $12 WHERE id = $1"
    );
    // 占位符按编号依次绑：$10 是 secret，Keep / Clear 时 SQL 里没有它，但也得绑个占位的 NULL 把位置顶住
    let done = sqlx::query(&sql)
        .bind(id)
        .bind(&cfg.name)
        .bind(&ops)
        .bind(&cfg.field_ids)
        .bind(&cfg.url)
        .bind(&cfg.method)
        .bind(serde_json::to_value(&cfg.headers).expect("BTreeMap 一定能序列化"))
        .bind(&cfg.body_template)
        .bind(cfg.retries)
        .bind(secret_val)
        .bind(cfg.active)
        .bind(now)
        .execute(&mut *tx)
        .await;
    duplicate("name", "同一张表下已有同名的 Webhook", done)?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::UPDATE, crate::audit::target::WEBHOOK)
            .of(Some(id))
            .in_table(cur.table_id)
            .named(cfg.name.clone())
            .before(serde_json::json!({ "name": cur.name, "url": cur.url, "method": cur.method, "active": cur.active }))
            .after(serde_json::json!({ "name": cfg.name, "url": cfg.url, "method": cfg.method, "active": cfg.active,
                "secret": match &cfg.secret {
                    SecretChange::Keep => serde_json::Value::Null,
                    SecretChange::Clear => serde_json::json!("cleared"),
                    SecretChange::Set(_) => serde_json::json!("set"),
                } }))
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(Webhook {
        id,
        table_id: cur.table_id,
        name: cfg.name,
        ops: cfg.ops,
        field_ids: cfg.field_ids,
        url: cfg.url,
        method: cfg.method,
        headers: cfg.headers,
        body_template: cfg.body_template,
        has_secret: !matches!(cfg.secret, SecretChange::Clear)
            && (cur.has_secret || matches!(cfg.secret, SecretChange::Set(_))),
        retries: cfg.retries,
        active: cfg.active,
        created_at: cur.created_at,
        updated_at: now,
    })
}

pub async fn delete(meta: &PgPool, id: Uuid) -> Result<(), AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let cur = lock_webhook(&mut tx, id).await?;
    let now = time::now_ms();
    sqlx::query("UPDATE mt_meta.webhook SET deleted_at = $2, updated_at = $2 WHERE id = $1")
        .bind(id)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    crate::audit::log(
        &mut tx,
        crate::audit::entry(crate::audit::action::DELETE, crate::audit::target::WEBHOOK)
            .of(Some(id))
            .in_table(cur.table_id)
            .named(cur.name),
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

// ══ 扇出 ══

/// 在事件落表的同一个事务里，给每个「启用且匹配」的 Webhook 生成待投递记录。
/// 规则在迁移 0005 的 mt_meta.fan_out_webhooks() 里。返回生成了几条。
pub async fn fan_out_tx(
    tx: &mut Transaction<'_, Postgres>,
    event_ids: &[Uuid],
) -> Result<usize, AppError> {
    if event_ids.is_empty() {
        return Ok(0);
    }
    let n: i32 = sqlx::query_scalar("SELECT mt_meta.fan_out_webhooks($1)")
        .bind(event_ids.to_vec())
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(n.max(0) as usize)
}

// ══ 投递日志 ══

pub struct DeliveryQuery {
    pub limit: i64,
    pub cursor: Option<Cursor>,
    pub status: Option<DeliveryStatus>,
}

#[derive(Debug, sqlx::FromRow)]
struct DeliveryRow {
    id: Uuid,
    webhook_id: Uuid,
    event_id: Option<Uuid>,
    record_id: Option<Uuid>,
    op: Option<String>,
    status: String,
    attempts: i32,
    request: Option<Value>,
    response_status: Option<i32>,
    response_body: Option<String>,
    error: Option<String>,
    ms: Option<i32>,
    next_attempt_at: DateTime<Utc>,
    created_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
}

impl DeliveryRow {
    fn into_delivery(self) -> Result<WebhookDelivery, AppError> {
        let status = DeliveryStatus::parse(&self.status).ok_or_else(|| {
            AppError::internal(format!("投递 {} 的 status 非法：{}", self.id, self.status))
        })?;
        Ok(WebhookDelivery {
            id: self.id,
            webhook_id: self.webhook_id,
            event_id: self.event_id,
            record_id: self.record_id,
            op: self.op.as_deref().and_then(Op::parse),
            status,
            attempts: self.attempts,
            request: self.request,
            response_status: self.response_status,
            response_body: self.response_body,
            error: self.error,
            ms: self.ms,
            next_attempt_at: (status == DeliveryStatus::Pending).then_some(self.next_attempt_at),
            created_at: self.created_at,
            finished_at: self.finished_at,
        })
    }
}

/// 投递日志，新的在前。返回 (本页, 下一页游标；None = 最后一页)。
pub async fn deliveries(
    meta: &PgPool,
    webhook_id: Uuid,
    q: &DeliveryQuery,
) -> Result<(Vec<WebhookDelivery>, Option<String>), AppError> {
    get(meta, webhook_id).await?;
    let sql = format!(
        "SELECT {DELIVERY_COLS} FROM mt_meta.webhook_delivery \
         WHERE webhook_id = $1 \
           AND ($2::timestamptz IS NULL OR (created_at, id) < ($2, $3::uuid)) \
           AND ($4::text IS NULL OR status = $4) \
         ORDER BY created_at DESC, id DESC LIMIT $5"
    );
    let (since_at, since_id) = match &q.cursor {
        Some(c) => (Some(c.at), Some(c.id)),
        None => (None, None),
    };
    let rows: Vec<DeliveryRow> = sqlx::query_as(&sql)
        .bind(webhook_id)
        .bind(since_at)
        .bind(since_id)
        .bind(q.status.map(|s| s.as_str()))
        .bind(q.limit + 1)
        .fetch_all(meta)
        .await
        .map_err(db_error)?;
    let more = rows.len() as i64 > q.limit;
    let rows: Vec<DeliveryRow> = rows.into_iter().take(q.limit as usize).collect();
    let next = match (more, rows.last()) {
        (true, Some(last)) => Some(
            Cursor {
                at: last.created_at,
                id: last.id,
            }
            .encode(),
        ),
        _ => None,
    };
    let items = rows
        .into_iter()
        .map(DeliveryRow::into_delivery)
        .collect::<Result<Vec<_>, _>>()?;
    Ok((items, next))
}

// ══ 发送测试 ══

#[derive(Debug, sqlx::FromRow)]
struct LatestRecordRow {
    id: Uuid,
    version: i32,
    data: Value,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    created_by: Option<Uuid>,
    updated_by: Option<Uuid>,
}

/// 给 Webhook 排一条「发送测试」：用表里最新一条记录（没有就 after 为空），op 为空、event_id 为空。
/// 返回投递 id（前端拿它轮询投递日志）。
pub async fn enqueue_test(meta: &PgPool, id: Uuid) -> Result<Uuid, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let hook = lock_webhook(&mut tx, id).await?;
    let table_name: String = sqlx::query_scalar("SELECT name FROM mt_meta.table_def WHERE id = $1")
        .bind(hook.table_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    let schema = load_schema_tx(&mut tx, hook.table_id).await?;
    let latest: Option<LatestRecordRow> = sqlx::query_as(
        "SELECT id, version, data, created_at, updated_at, created_by, updated_by \
         FROM mt_data.record WHERE table_id = $1 AND deleted_at IS NULL \
         ORDER BY updated_at DESC, id DESC LIMIT 1",
    )
    .bind(hook.table_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let now = time::now_ms();
    let (record_id, after) = match latest {
        Some(r) => {
            let empty = Map::new();
            let keyed = r.data.as_object().unwrap_or(&empty);
            let rec = decode_record(
                &schema,
                r.id,
                r.version,
                keyed,
                r.created_at,
                r.updated_at,
                r.created_by,
                r.updated_by,
            );
            (
                Some(r.id),
                serde_json::to_value(&rec).expect("Record 一定能序列化"),
            )
        }
        None => (None, Value::Null),
    };
    let payload = serde_json::json!({
        "event": {
            "op": "test",
            "occurredAt": time::fmt(now),
            "tableId": hook.table_id,
            "tableName": table_name,
            "actor": { "id": null, "kind": "system" },
            "changedFieldIds": [],
        },
        "recordId": record_id,
        "before": null,
        "after": after,
    });
    let delivery = new_id();
    sqlx::query(
        "INSERT INTO mt_meta.webhook_delivery (id, webhook_id, event_id, record_id, op, payload, next_attempt_at, created_at) \
         VALUES ($1, $2, NULL, $3, NULL, $4, $5, $5)",
    )
    .bind(delivery)
    .bind(id)
    .bind(record_id)
    .bind(payload)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(delivery)
}

// ══ worker 用：认领、写回、清理 ══

/// 一条被认领的待发投递 + 发它需要的全部配置。
#[derive(Debug, Clone)]
pub struct Claimed {
    pub created_by: Option<Uuid>,
    pub base_id: Uuid,
    pub id: Uuid,
    pub webhook_id: Uuid,
    pub table_id: Uuid,
    /// 「发送测试」为空
    pub op: Option<Op>,
    pub payload: Value,
    /// 含这一次
    pub attempts: i32,
    pub retries: i32,
    pub url: String,
    pub method: String,
    pub headers: BTreeMap<String, String>,
    pub body_template: Option<String>,
    pub secret: Option<String>,
}

#[derive(Debug, sqlx::FromRow)]
struct DueRow {
    created_by: Option<Uuid>,
    base_id: Uuid,
    id: Uuid,
    webhook_id: Uuid,
    table_id: Uuid,
    op: Option<String>,
    payload: Value,
    attempts: i32,
    retries: i32,
    url: String,
    method: String,
    headers: Value,
    body_template: Option<String>,
    secret: Option<String>,
}

/// 认领一批到点的待发投递（SKIP LOCKED：多实例不会拿到同一条）。
/// 顺手做两件事：退回卡住的 sending；把「Webhook 已停用 / 删除」的待发记为 skipped。
pub async fn claim_due(meta: &PgPool, limit: i64) -> Result<Vec<Claimed>, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    sqlx::query(&format!(
        "UPDATE mt_meta.webhook_delivery SET status = 'pending', claimed_at = NULL \
         WHERE status = 'sending' AND claimed_at < now() - {STALE_SENDING}"
    ))
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "UPDATE mt_meta.webhook_delivery d SET status = 'skipped', error = 'Webhook 已停用或删除', \
             next_attempt_at = now(), finished_at = now(), claimed_at = NULL \
         WHERE d.id IN ( \
             SELECT d2.id FROM mt_meta.webhook_delivery d2 \
             JOIN mt_meta.webhook w ON w.id = d2.webhook_id \
             WHERE d2.status = 'pending' AND d2.next_attempt_at <= now() \
               AND (NOT w.active OR w.deleted_at IS NOT NULL) \
             ORDER BY d2.next_attempt_at LIMIT $1 FOR UPDATE SKIP LOCKED)",
    )
    .bind(limit)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    let rows: Vec<DueRow> = sqlx::query_as(
        "SELECT d.id, d.webhook_id, w.table_id, w.created_by, t.base_id, d.op, d.payload, d.attempts, w.retries, w.url, w.method, \
                w.headers, w.body_template, w.secret \
         FROM mt_meta.webhook_delivery d \
         JOIN mt_meta.webhook w ON w.id = d.webhook_id JOIN mt_meta.table_def t ON t.id=w.table_id \
         WHERE d.status = 'pending' AND d.next_attempt_at <= now() AND w.active AND w.deleted_at IS NULL \
         ORDER BY d.next_attempt_at LIMIT $1 FOR UPDATE OF d SKIP LOCKED",
    )
    .bind(limit)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    if rows.is_empty() {
        tx.commit().await.map_err(db_error)?;
        return Ok(vec![]);
    }
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    sqlx::query(
        "UPDATE mt_meta.webhook_delivery SET status = 'sending', claimed_at = now(), attempts = attempts + 1 \
         WHERE id = ANY($1)",
    )
    .bind(&ids)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    rows.into_iter()
        .map(|r| {
            let headers: BTreeMap<String, String> =
                serde_json::from_value(r.headers).map_err(|e| {
                    AppError::internal(format!("Webhook {} 的 headers 不是对象：{e}", r.webhook_id))
                })?;
            Ok(Claimed {
                created_by: r.created_by,
                base_id: r.base_id,
                id: r.id,
                webhook_id: r.webhook_id,
                table_id: r.table_id,
                op: r.op.as_deref().and_then(Op::parse),
                payload: r.payload,
                attempts: r.attempts + 1,
                retries: r.retries,
                url: r.url,
                method: r.method,
                headers,
                body_template: r.body_template,
                secret: r.secret,
            })
        })
        .collect()
}

/// 一次发送的结果（worker 交回来）。
pub struct DeliveryResult {
    pub id: Uuid,
    pub attempts: i32,
    pub retries: i32,
    pub request: OutgoingRequest,
    pub response_status: Option<i32>,
    pub response_body: Option<String>,
    pub error: Option<String>,
    pub ms: Option<i32>,
    pub outcome: Outcome,
}

/// 写回一次发送的结果：成功 / 失败 / 等会儿重发（attempts 含这一次；总共最多 retries + 1 次）。
pub async fn finish(meta: &PgPool, r: &DeliveryResult) -> Result<(), AppError> {
    let retry = r.outcome == Outcome::Retryable && r.attempts <= r.retries;
    let status = match r.outcome {
        Outcome::Success => DeliveryStatus::Success,
        Outcome::Permanent => DeliveryStatus::Failed,
        Outcome::Retryable if retry => DeliveryStatus::Pending,
        Outcome::Retryable => DeliveryStatus::Failed,
    };
    let now = time::now_ms();
    let next = if retry {
        chrono::Duration::seconds(retry_delay(r.attempts))
    } else {
        chrono::Duration::zero()
    };
    let next_at = now + next;
    let error = match (&r.error, r.outcome) {
        (Some(e), _) => Some(e.clone()),
        (None, Outcome::Permanent) => Some(format!(
            "HTTP {}：对方拒绝，不再重试",
            r.response_status.unwrap_or(0)
        )),
        (None, _) => None,
    };
    let body = r.response_body.as_deref().map(truncate_utf8);
    sqlx::query(
        "UPDATE mt_meta.webhook_delivery SET status = $2, request = $3, response_status = $4, response_body = $5, \
             error = $6, ms = $7, next_attempt_at = $8, finished_at = $9, claimed_at = NULL WHERE id = $1",
    )
    .bind(r.id)
    .bind(status.as_str())
    .bind(serde_json::to_value(&r.request).expect("OutgoingRequest 一定能序列化"))
    .bind(r.response_status)
    .bind(body)
    .bind(error)
    .bind(r.ms)
    .bind(next_at)
    .bind((status != DeliveryStatus::Pending).then_some(now))
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// 清掉保留期之前的投递日志。返回删了几行。
pub async fn prune(meta: &PgPool, before: DateTime<Utc>) -> Result<u64, AppError> {
    let n = sqlx::query(
        "DELETE FROM mt_meta.webhook_delivery WHERE id IN ( \
             SELECT id FROM mt_meta.webhook_delivery WHERE created_at < $1 ORDER BY created_at LIMIT $2)",
    )
    .bind(before)
    .bind(PRUNE_BATCH)
    .execute(meta)
    .await
    .map_err(db_error)?;
    Ok(n.rows_affected())
}

/// 按字节截到上限，不切在字符中间。
fn truncate_utf8(s: &str) -> String {
    if s.len() <= MAX_RESPONSE_BODY {
        return s.to_string();
    }
    let mut end = MAX_RESPONSE_BODY;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}
