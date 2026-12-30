//! T3 入站 Webhook 端点与收件（表 `mt_meta.hook_endpoint` / `mt_meta.hook_receipt`，合同 docs/API-M12.md）。
//!
//! 这里只做存取与事务；凭据怎么生成、怎么验签、怎么限流在 mt-api。审计与业务同一事务：
//! 建 / 轮换 / 停用都记端点 id、版本与操作，**不记凭据、不记请求原文**；收件只留最小输入（声明的字段）。
//!
//! 新表一律用运行时查询（原因见 public_shares.rs）。

use chrono::{DateTime, Duration, Utc};
use mt_core::automation::{RunTrigger, TriggerType};
use mt_core::error::{AppError, ErrorCode};
use mt_core::hook::HookField;
use serde_json::{Value, json};
use sqlx::postgres::PgPool;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::error::{db_error, not_found};

const COLS: &str = "id, automation_id, base_id, mode, credential_hash, secret_enc, fields, retention_days, status, version, created_by, created_at, updated_at, rotated_at, disabled_at";

/// 过期收件一次最多删这么多行。
const PRUNE_BATCH: i64 = 5000;

/// 凭据模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookMode {
    /// `Authorization: Bearer mthk_…`
    Bearer,
    /// `x-mt-signature: sha256=<hex>`，HMAC-SHA256(密钥, 时间戳 ⏎ 事件号 ⏎ 原始请求体)
    Signature,
}

impl HookMode {
    pub fn as_str(self) -> &'static str {
        match self {
            HookMode::Bearer => "bearer",
            HookMode::Signature => "signature",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "bearer" => Some(HookMode::Bearer),
            "signature" => Some(HookMode::Signature),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct HookEndpoint {
    pub id: Uuid,
    pub automation_id: Uuid,
    pub base_id: Uuid,
    pub mode: HookMode,
    /// bearer：token 的 sha256；signature：密钥的 sha256。只用来比对，不用于验签。
    pub credential_hash: String,
    /// signature 模式的密钥密文（验签时解开来用）；bearer 模式为空。
    pub secret_enc: Option<String>,
    /// 发布时的输入字段快照：收件只认这份。
    pub fields: Vec<HookField>,
    pub retention_days: i32,
    pub enabled: bool,
    /// 每次换凭据 / 重新启用 +1。
    pub version: i64,
    /// 最后一次生成 / 重新启用端点的人：运行以他的当前权限执行。
    pub created_by: Uuid,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub rotated_at: Option<DateTime<Utc>>,
    pub disabled_at: Option<DateTime<Utc>>,
}

pub struct NewHookEndpoint {
    pub automation_id: Uuid,
    pub base_id: Uuid,
    pub mode: HookMode,
    pub credential_hash: String,
    pub secret_enc: Option<String>,
    pub fields: Vec<HookField>,
    pub retention_days: u16,
    pub created_by: Uuid,
}

/// 建端点之后发生了什么（进审计）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Created {
    Create,
    /// 停用的端点重新启用
    Enable,
    /// 已启用的端点重新发凭据（旧凭据立即失效）
    Reissue,
}

impl Created {
    fn op(self) -> &'static str {
        match self {
            Created::Create => "create",
            Created::Enable => "enable",
            Created::Reissue => "reissue",
        }
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    automation_id: Uuid,
    base_id: Uuid,
    mode: String,
    credential_hash: String,
    secret_enc: Option<String>,
    fields: Value,
    retention_days: i32,
    status: String,
    version: i64,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    rotated_at: Option<DateTime<Utc>>,
    disabled_at: Option<DateTime<Utc>>,
}

impl TryFrom<Row> for HookEndpoint {
    type Error = AppError;

    fn try_from(r: Row) -> Result<Self, AppError> {
        let mode = HookMode::parse(&r.mode)
            .ok_or_else(|| AppError::internal(format!("端点 {} 的凭据模式不对", r.id)))?;
        let enabled = match r.status.as_str() {
            "enabled" => true,
            "disabled" => false,
            _ => return Err(AppError::internal(format!("端点 {} 的状态不对", r.id))),
        };
        let fields = serde_json::from_value(r.fields)
            .map_err(|_| AppError::internal(format!("端点 {} 的输入字段快照解析失败", r.id)))?;
        Ok(Self {
            id: r.id,
            automation_id: r.automation_id,
            base_id: r.base_id,
            mode,
            credential_hash: r.credential_hash,
            secret_enc: r.secret_enc,
            fields,
            retention_days: r.retention_days,
            enabled,
            version: r.version,
            created_by: r.created_by,
            created_at: r.created_at,
            updated_at: r.updated_at,
            rotated_at: r.rotated_at,
            disabled_at: r.disabled_at,
        })
    }
}

fn audit_entry(
    action: &'static str,
    e: &HookEndpoint,
    automation_name: &str,
) -> crate::audit::AuditEntry {
    crate::audit::entry(action, crate::audit::target::HOOK_ENDPOINT)
        .base(Some(e.base_id))
        .of(Some(e.id))
        .named(format!("{automation_name} · 入站端点"))
}

/// 建端点；同一自动化已有端点时就地更新：停用的重新启用，启用的重新发凭据。两种情况版本都 +1，
/// created_by 也换成这次操作的人（新凭据在他手里，之后的运行按他的当前权限执行）。
/// 凭据摘要 / 密文由调用方生成。
pub async fn create(
    meta: &PgPool,
    n: NewHookEndpoint,
    automation_name: &str,
) -> Result<(HookEndpoint, Created), AppError> {
    #[derive(sqlx::FromRow)]
    struct Upsert {
        #[sqlx(flatten)]
        row: Row,
        inserted: bool,
    }
    let id = mt_core::new_id();
    let mut tx = meta.begin().await.map_err(db_error)?;
    let up: Upsert = sqlx::query_as(&format!(
        "INSERT INTO mt_meta.hook_endpoint ({COLS}) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'enabled', 1, $9, now(), now(), NULL, NULL) \
         ON CONFLICT (automation_id) DO UPDATE SET \
            mode = EXCLUDED.mode, credential_hash = EXCLUDED.credential_hash, secret_enc = EXCLUDED.secret_enc, \
            fields = EXCLUDED.fields, retention_days = EXCLUDED.retention_days, status = 'enabled', \
            version = mt_meta.hook_endpoint.version + 1, created_by = EXCLUDED.created_by, \
            rotated_at = now(), disabled_at = NULL, updated_at = now() \
         RETURNING {COLS}, (xmax = 0) AS inserted"
    ))
    .bind(id)
    .bind(n.automation_id)
    .bind(n.base_id)
    .bind(n.mode.as_str())
    .bind(&n.credential_hash)
    .bind(&n.secret_enc)
    .bind(json!(n.fields))
    .bind(i32::from(n.retention_days))
    .bind(n.created_by)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let how = if up.inserted {
        Created::Create
    } else if up.row.disabled_at.is_some() {
        Created::Enable
    } else {
        Created::Reissue
    };
    let e = HookEndpoint::try_from(up.row)?;
    crate::audit::log(
        &mut tx,
        audit_entry(crate::audit::action::CREATE, &e, automation_name)
            .after(json!({ "op": how.op(), "version": e.version, "mode": e.mode.as_str() })),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok((e, how))
}

pub async fn get(meta: &PgPool, id: Uuid) -> Result<HookEndpoint, AppError> {
    let row: Option<Row> = sqlx::query_as(&format!(
        "SELECT {COLS} FROM mt_meta.hook_endpoint WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(meta)
    .await
    .map_err(db_error)?;
    HookEndpoint::try_from(row.ok_or_else(|| not_found("入站端点"))?)
}

/// 某个自动化的端点（最多一个）。
pub async fn by_automation(
    meta: &PgPool,
    automation_id: Uuid,
) -> Result<Option<HookEndpoint>, AppError> {
    let row: Option<Row> = sqlx::query_as(&format!(
        "SELECT {COLS} FROM mt_meta.hook_endpoint WHERE automation_id = $1"
    ))
    .bind(automation_id)
    .fetch_optional(meta)
    .await
    .map_err(db_error)?;
    row.map(HookEndpoint::try_from).transpose()
}

fn closed() -> AppError {
    AppError::new(
        ErrorCode::HookClosed,
        "入站端点已停用，先重新启用再轮换凭据",
    )
}

/// 轮换：换凭据、版本 +1。旧凭据立即失效。端点停用中 → HOOK_CLOSED；不存在 → 404。
pub async fn rotate(
    meta: &PgPool,
    id: Uuid,
    credential_hash: &str,
    secret_enc: Option<&str>,
    automation_name: &str,
) -> Result<HookEndpoint, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let row: Option<Row> = sqlx::query_as(&format!(
        "UPDATE mt_meta.hook_endpoint SET credential_hash = $2, secret_enc = $3, version = version + 1, \
            rotated_at = now(), updated_at = now() \
         WHERE id = $1 AND status = 'enabled' RETURNING {COLS}"
    ))
    .bind(id)
    .bind(credential_hash)
    .bind(secret_enc)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let Some(row) = row else {
        tx.rollback().await.map_err(db_error)?;
        return match by_id_any_status(meta, id).await? {
            None => Err(not_found("入站端点")),
            Some(_) => Err(closed()),
        };
    };
    let e = HookEndpoint::try_from(row)?;
    crate::audit::log(
        &mut tx,
        audit_entry(crate::audit::action::UPDATE, &e, automation_name)
            .after(json!({ "op": "rotate", "version": e.version })),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(e)
}

async fn by_id_any_status(meta: &PgPool, id: Uuid) -> Result<Option<HookEndpoint>, AppError> {
    match get(meta, id).await {
        Ok(e) => Ok(Some(e)),
        Err(e) if e.code == ErrorCode::ResourceNotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// 停用（幂等：已经停用的再停一次也不报错，不重复记审计）。凭据摘要换成一个随机值：停用期间的旧凭据
/// 即使端点重新启用也对不上，密文清掉。
pub async fn disable(
    meta: &PgPool,
    id: Uuid,
    replacement_hash: &str,
    automation_name: &str,
) -> Result<HookEndpoint, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    let row: Option<Row> = sqlx::query_as(&format!(
        "UPDATE mt_meta.hook_endpoint SET status = 'disabled', disabled_at = now(), credential_hash = $2, \
            secret_enc = NULL, updated_at = now() \
         WHERE id = $1 AND status = 'enabled' RETURNING {COLS}"
    ))
    .bind(id)
    .bind(replacement_hash)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let Some(row) = row else {
        tx.rollback().await.map_err(db_error)?;
        return get(meta, id).await;
    };
    let e = HookEndpoint::try_from(row)?;
    crate::audit::log(
        &mut tx,
        audit_entry(crate::audit::action::DELETE, &e, automation_name)
            .after(json!({ "op": "disable", "version": e.version })),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(e)
}

/// 发布时把输入字段快照同步到端点（端点跟着线上的触发器走）。没有端点就什么都不做。
pub async fn sync_fields_tx(
    tx: &mut Transaction<'_, Postgres>,
    automation_id: Uuid,
    fields: &[HookField],
    retention_days: u16,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE mt_meta.hook_endpoint SET fields = $2, retention_days = $3, updated_at = now() \
         WHERE automation_id = $1 AND (fields <> $2::jsonb OR retention_days <> $3)",
    )
    .bind(automation_id)
    .bind(json!(fields))
    .bind(i32::from(retention_days))
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// 一次受理的结果。
#[derive(Debug, Clone)]
pub struct Receipt {
    /// 对外只给这个
    pub receipt_no: Uuid,
    pub run_id: Option<Uuid>,
    pub accepted_at: DateTime<Utc>,
    /// 同端点同事件号同内容再来：true，受理号与第一次一样，不再入队
    pub duplicate: bool,
}

/// 受理一笔：收件 + 入队在同一事务。返回 [Receipt]；同号异内容 → `HOOK_EVENT_CONFLICT`。
///
/// 自动化在受理与入队之间被删 → 入队的 INSERT 选不到行 → 整个事务回滚（收件不落），
/// 发送端重投时能重新受理。
pub async fn receive(
    meta: &PgPool,
    ep: &HookEndpoint,
    event_id: &str,
    body_hash: &str,
    input: Value,
    now: DateTime<Utc>,
) -> Result<Receipt, AppError> {
    let mut tx = meta.begin().await.map_err(db_error)?;
    // 与自动化发布 / 停用使用相同的锁顺序：自动化行先于端点行。API 层校验的是请求开始时的
    // 快照；这里再校验一次，避免旧凭据或已停用的触发器在并发窗口内仍被受理。
    crate::automations::ensure_webhook_open_tx(&mut tx, ep.automation_id).await?;
    let current: Option<Row> = sqlx::query_as(&format!(
        "SELECT {COLS} FROM mt_meta.hook_endpoint WHERE id = $1 FOR UPDATE"
    ))
    .bind(ep.id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let current = HookEndpoint::try_from(current.ok_or_else(|| not_found("入站端点"))?)?;
    if !current.enabled
        || current.version != ep.version
        || current.mode != ep.mode
        || current.credential_hash != ep.credential_hash
    {
        return Err(closed());
    }
    // 发布会在不轮换凭据的情况下更新输入字段快照。请求按旧快照解析过，因此字段变化时拒绝，
    // 让发送端刷新端点定义后重发，避免把不完整的旧输入当成新版本的有效事件。
    if current.fields != ep.fields || current.retention_days != ep.retention_days {
        return Err(AppError::new(
            ErrorCode::HookClosed,
            "入站端点字段已更新，请按最新字段定义重试",
        ));
    }
    let receipt_no = mt_core::new_id();
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO mt_meta.hook_receipt (endpoint_id, event_id, body_hash, receipt_no, input, accepted_at, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) \
         ON CONFLICT (endpoint_id, event_id) DO NOTHING RETURNING receipt_no",
    )
    .bind(ep.id)
    .bind(event_id)
    .bind(body_hash)
    .bind(receipt_no)
    .bind(&input)
    .bind(now)
    .bind(now + Duration::days(i64::from(current.retention_days)))
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let Some(inserted) = inserted else {
        // 已受理过：比对原文摘要，一样就回原受理号，不一样就拒绝
        let row: Option<(Uuid, String, Option<Uuid>, DateTime<Utc>)> = sqlx::query_as(
            "SELECT receipt_no, body_hash, run_id, accepted_at FROM mt_meta.hook_receipt \
             WHERE endpoint_id = $1 AND event_id = $2",
        )
        .bind(ep.id)
        .bind(event_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.rollback().await.map_err(db_error)?;
        let (no, hash, run_id, accepted_at) =
            row.ok_or_else(|| AppError::internal("读取入站收件记录失败"))?;
        if hash != body_hash {
            return Err(AppError::new(
                ErrorCode::HookEventConflict,
                "这个事件号已经受理过，但内容和上次不一样；换一个事件号再发",
            ));
        }
        return Ok(Receipt {
            receipt_no: no,
            run_id,
            accepted_at,
            duplicate: true,
        });
    };
    let mut t = RunTrigger::new(TriggerType::WebhookReceived);
    t.time = Some(now);
    let run = crate::automations::enqueue_tx(
        &mut tx,
        current.automation_id,
        &t,
        Some(current.created_by),
    )
    .await?;
    sqlx::query(
        "UPDATE mt_meta.hook_receipt SET run_id = $3 WHERE endpoint_id = $1 AND event_id = $2",
    )
    .bind(ep.id)
    .bind(event_id)
    .bind(run)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    // 运行输入：模板里 {{trigger.body.<字段>}} 取的就是这里的 body（最小输入，不是原始请求体）
    sqlx::query("INSERT INTO mt_meta.automation_run_input(run_id, payload) VALUES ($1, $2)")
        .bind(run)
        .bind(json!({ "eventId": event_id, "receiptNo": inserted, "body": input }))
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(Receipt {
        receipt_no: inserted,
        run_id: Some(run),
        accepted_at: now,
        duplicate: false,
    })
}

/// 删掉过了保留期的收件。
pub async fn prune(meta: &PgPool, before: DateTime<Utc>) -> Result<u64, AppError> {
    let n = sqlx::query(
        "DELETE FROM mt_meta.hook_receipt \
         WHERE (endpoint_id, event_id) IN (\
             SELECT endpoint_id, event_id FROM mt_meta.hook_receipt WHERE expires_at < $1 LIMIT $2)",
    )
    .bind(before)
    .bind(PRUNE_BATCH)
    .execute(meta)
    .await
    .map_err(db_error)?
    .rows_affected();
    Ok(n)
}
