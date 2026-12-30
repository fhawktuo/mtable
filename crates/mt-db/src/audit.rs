//! 审计链（方案 docs/审计日志与防篡改方案.md §4）：读链头、校验。
//!
//! 链由触发器维护（迁移 0028），这里只有读与算。校验永远「报告」而不报错：
//! 断了是状态（`ok = false` + 断点列表），不是异常（方案 D10）。
//!
//! 每条链查四次：新链行的逐行对账（一条 SQL，见 [verify]）、断点明细、日志表里的游离行、链头。
//! 全量校验要走完所有链行并对每行重算规范化哈希，大库上不快——调用方用 ddl 池，
//! 只在启动和页面点「校验」时做；平时每几秒只对 seq 更大的新行做增量。

use chrono::{DateTime, Utc};
use mt_core::Settings;
use mt_core::audit::{
    AnchorVerification, AuditStatus, BROKEN_LIMIT, Broken, ChainStatus, RECONCILE_LIMIT, Reason,
    ReconcileReport, RecordGap,
};
use mt_core::error::AppError;
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::PgPool;
use crate::error::db_error;

/// 五条链 = 五张日志表（方案 D1）。操作日志 audit_log（方案 §6）同一条管线。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Chain {
    RecordRevision,
    SettingLog,
    McpCall,
    LlmCall,
    AuditLog,
}

impl Chain {
    pub const ALL: &'static [Chain] = &[
        Chain::RecordRevision,
        Chain::SettingLog,
        Chain::McpCall,
        Chain::LlmCall,
        Chain::AuditLog,
    ];

    /// 链名 = 日志表名，也是页面上的标识。
    pub fn name(self) -> &'static str {
        match self {
            Chain::RecordRevision => "record_revision",
            Chain::SettingLog => "app_setting_log",
            Chain::McpCall => "mcp_call",
            Chain::LlmCall => "llm_call",
            Chain::AuditLog => "audit_log",
        }
    }

    /// 规范化函数（迁移 0028 §3）；版本号跟在名字里，校验和触发器用的是同一个。
    fn canonical(self) -> &'static str {
        match self {
            Chain::RecordRevision => "audit_canonical_record_revision_v1",
            Chain::SettingLog => "audit_canonical_app_setting_log_v1",
            Chain::McpCall => "audit_canonical_mcp_call_v1",
            Chain::LlmCall => "audit_canonical_llm_call_v1",
            Chain::AuditLog => "audit_canonical_audit_log_v1",
        }
    }
}

/// 保留期截止时间（方案 §4.5）：日志行比它早、又不见了，算按期清理（PURGED，黄）而不是被动了
/// （ROW_MISSING，红）。`None` = 这张表永不清理。
#[derive(Debug, Clone, Copy)]
pub struct Cutoffs {
    pub record_revision: Option<DateTime<Utc>>,
    pub mcp_call: Option<DateTime<Utc>>,
    pub llm_call: Option<DateTime<Utc>>,
}

impl Cutoffs {
    /// 与 worker 的过期清理同一口径：天数 > 0 才算有保留期。
    pub fn from_settings(s: &Settings, now: DateTime<Utc>) -> Self {
        let r = &s.retention;
        let ago = |days: i64| (days > 0).then(|| now - chrono::Duration::days(days));
        Self {
            record_revision: ago(r.history_days),
            mcp_call: ago(r.mcp_call_days),
            llm_call: ago(r.llm_call_days),
        }
    }

    fn of(&self, chain: Chain) -> Option<DateTime<Utc>> {
        match chain {
            Chain::RecordRevision => self.record_revision,
            Chain::McpCall => self.mcp_call,
            Chain::LlmCall => self.llm_call,
            // 设置修改记录、操作日志没有保留期
            Chain::SettingLog | Chain::AuditLog => None,
        }
    }
}

/// 一条链一次校验的原始结果（还没合并进状态）。
#[derive(Debug, Clone)]
pub struct Report {
    pub from_seq: i64,
    pub verified_seq: i64,
    pub verified_head: String,
    pub head_seq: i64,
    pub head_hash: String,
    pub ok: i64,
    pub purged: i64,
    pub released: i64,
    /// 断点明细（含链头不一致时的那一条），最多 `limit` 条加一。
    pub broken: Vec<Broken>,
    pub broken_total: i64,
    pub unlinked: i64,
}

/// 对账用的公共部分：范围 seq > $2 的链行 → 每行两个判断：链本身对不对（chain_reason）、
/// 日志行对不对（row_reason）。参数：$1 链名、$2 from_seq、$3 from_seq 那行的 hash（全量时 0x00）、
/// $4 保留期截止、$5 明细上限。表名与规范化函数名由 [verify] 按 [Chain] 填进来（都是常量）。
const CTE: &str = "WITH c AS (
    SELECT chain, seq, row_id, kind, algo, row_hash, prev_hash, hash, created_at,
           lag(hash) OVER (ORDER BY seq) AS expect_prev,
           lag(seq)  OVER (ORDER BY seq) AS expect_seq
    FROM mt_meta.audit_chain WHERE chain = $1 AND seq > $2
), rel AS (
    SELECT DISTINCT row_id FROM mt_meta.audit_chain WHERE chain = $1 AND kind = 'release'
), j AS (
    SELECT c.*,
           CASE
               WHEN c.kind = 'row' AND c.algo <> 1 THEN 'UNKNOWN_ALGO'
               WHEN c.kind = 'row' AND t.id IS NULL THEN
                   CASE WHEN rel.row_id IS NOT NULL THEN 'RELEASED'
                        WHEN $4::timestamptz IS NOT NULL AND c.created_at < $4 THEN 'PURGED'
                        ELSE 'ROW_MISSING' END
               WHEN c.kind = 'row' AND sha256(convert_to(mt_meta.{canonical}(t)::text, 'UTF8'))
                    IS DISTINCT FROM c.row_hash THEN 'ROW_CHANGED'
               ELSE NULL END AS row_reason,
           CASE
               WHEN c.expect_seq IS DISTINCT FROM c.seq - 1 AND c.seq > $2 + 1 THEN 'CHAIN_GAP'
               WHEN c.prev_hash IS DISTINCT FROM coalesce(c.expect_prev, $3::bytea) THEN 'CHAIN_BROKEN'
               WHEN c.hash IS DISTINCT FROM mt_meta.audit_link_hash(
                    c.prev_hash, c.chain, c.kind, c.row_id, c.algo, c.row_hash, c.created_at) THEN 'CHAIN_BROKEN'
               ELSE NULL END AS chain_reason
    FROM c
    LEFT JOIN mt_meta.{table} t ON t.id = c.row_id
    LEFT JOIN rel ON rel.row_id = c.row_id
), v AS (SELECT *, coalesce(chain_reason, row_reason) AS reason FROM j)";

const AGG: &str = "SELECT
    count(*) FILTER (WHERE reason IS NULL),
    count(*) FILTER (WHERE reason = 'PURGED'),
    count(*) FILTER (WHERE reason = 'RELEASED'),
    count(*) FILTER (WHERE reason IS NOT NULL AND reason NOT IN ('PURGED', 'RELEASED')),
    coalesce(max(seq), $2),
    (SELECT hash FROM v ORDER BY seq DESC LIMIT 1)
FROM v";

const ROWS: &str = "SELECT seq, row_id, reason FROM v
    WHERE reason IS NOT NULL AND reason NOT IN ('PURGED', 'RELEASED')
    ORDER BY seq LIMIT $5";

/// 日志表里有、链里没有的行（触发器被绕过，或链行被删）。{table} 由 [verify] 填。
const UNLINKED: &str = "SELECT count(*) FROM mt_meta.{table} t WHERE NOT EXISTS (
    SELECT 1 FROM mt_meta.audit_chain c WHERE c.chain = $1 AND c.row_id = t.id AND c.kind = 'row')";

/// 校验一条链 `seq > from_seq` 的部分。
///
/// `from_prev` 是 seq = from_seq 那一行的 hash（第一条链行的前身是 0x00）；增量校验靠它把新行接上。
pub async fn verify(
    pool: &PgPool,
    chain: Chain,
    from_seq: i64,
    from_prev: &[u8],
    cutoff: Option<DateTime<Utc>>,
    limit: i64,
) -> Result<Report, AppError> {
    // 对账的几次查询必须看同一个快照，写入并发发生时也不能把不同时间的链尾和链头作比较。
    let mut tx = pool.begin().await.map_err(db_error)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    let cte = CTE
        .replace("{table}", chain.name())
        .replace("{canonical}", chain.canonical());
    let agg = format!("{cte} {AGG}");
    let (ok, purged, released, broken_total, last_seq, last_hash) =
        sqlx::query_as::<_, (i64, i64, i64, i64, i64, Option<Vec<u8>>)>(&agg)
            .bind(chain.name())
            .bind(from_seq)
            .bind(from_prev)
            .bind(cutoff)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    let rows: Vec<(i64, Option<Uuid>, String)> = sqlx::query_as(&format!("{cte} {ROWS}"))
        .bind(chain.name())
        .bind(from_seq)
        .bind(from_prev)
        .bind(cutoff)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    let mut broken: Vec<Broken> = rows
        .into_iter()
        .map(|(seq, row_id, reason)| Broken {
            seq,
            row_id,
            reason: Reason::parse(&reason).unwrap_or(Reason::UnknownAlgo),
        })
        .collect();
    let unlinked: i64 = sqlx::query_scalar(&UNLINKED.replace("{table}", chain.name()))
        .bind(chain.name())
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    let (head_seq, head_hash): (i64, Vec<u8>) =
        sqlx::query_as("SELECT seq, hash FROM mt_meta.audit_chain_head WHERE chain = $1")
            .bind(chain.name())
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    let verified_head = last_hash.unwrap_or_else(|| from_prev.to_vec());
    let mut broken_total = broken_total;
    // 链头和链尾对不上（有人删了链尾又把链头改回去）：单独一条断点
    if head_seq != last_seq || (head_seq > 0 && head_hash != verified_head) {
        broken.push(Broken {
            seq: head_seq,
            row_id: None,
            reason: Reason::ChainHeadMismatch,
        });
        broken_total += 1;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(Report {
        from_seq,
        verified_seq: last_seq,
        verified_head: hex(&verified_head),
        head_seq,
        head_hash: hex(&head_hash),
        ok,
        purged,
        released,
        broken,
        broken_total,
        unlinked,
    })
}

/// 四条链各跑一次 [verify]，合并成状态。`full` 从头对；否则从上次校验到的 seq 接着对，
/// 计数累加、断点保留——只有「链头不一致」那条每次重算（它说的是现在，不是历史）。
pub async fn verify_all(
    pool: &PgPool,
    prev: &AuditStatus,
    full: bool,
    cutoffs: &Cutoffs,
) -> Result<AuditStatus, AppError> {
    let mut chains = Vec::with_capacity(Chain::ALL.len());
    for &chain in Chain::ALL {
        let old = if full { None } else { prev.chain(chain.name()) };
        let (from_seq, from_prev) = match old {
            Some(o) if o.verified_seq > 0 => (o.verified_seq, unhex(&o.verified_head)),
            _ => (0, vec![0u8]), // 创世：链头初始 hash 是 0x00
        };
        let r = verify(
            pool,
            chain,
            from_seq,
            &from_prev,
            cutoffs.of(chain),
            BROKEN_LIMIT as i64,
        )
        .await?;
        let mut s = match old {
            Some(o) => o.clone(),
            None => ChainStatus::empty(chain.name()),
        };
        // 链头不一致描述的是上一次检查时的状态，每轮重新计算，避免累计和修复后仍报错。
        let old_head_mismatch = s.seq != s.verified_seq || (s.seq > 0 && s.head != s.verified_head);
        s.broken_total = s.broken_total.saturating_sub(i64::from(old_head_mismatch));
        s.seq = r.head_seq;
        s.head = r.head_hash.clone();
        s.broken.retain(|b| b.reason != Reason::ChainHeadMismatch);
        if full {
            s.ok = 0;
            s.purged = 0;
            s.released = 0;
            s.broken_total = 0;
            s.broken.clear();
        }
        s.ok += r.ok;
        s.purged += r.purged;
        s.released += r.released;
        s.broken_total += r.broken_total;
        s.broken.extend(r.broken);
        s.broken.sort_by_key(|b| b.seq);
        s.broken.truncate(BROKEN_LIMIT);
        s.unlinked = r.unlinked;
        s.verified_seq = r.verified_seq;
        s.verified_head = r.verified_head.clone();
        s.last_verified_at = Utc::now();
        chains.push(s);
    }
    let mut anchor_verification = verify_anchors(pool, full).await?;
    if !full {
        // 历史锚点的断点保留到下次全量校验。
        if let Some(previous) = &prev.anchor_verification {
            anchor_verification
                .broken
                .extend(previous.broken.iter().copied());
            anchor_verification.broken.sort_unstable();
            anchor_verification.broken.dedup();
            anchor_verification.broken.truncate(BROKEN_LIMIT);
            anchor_verification.ok = anchor_verification.broken.is_empty()
                && anchor_verification.head_mismatches.is_empty();
        }
    }
    let ok = anchor_verification.ok
        && chains
            .iter()
            .all(|c| c.broken_total == 0 && c.unlinked == 0);
    Ok(AuditStatus {
        ok,
        chains,
        full,
        checked_at: Some(Utc::now()),
        error: None,
        // 锚点状况、外部核对结果由别的线维护，调用方用 carry_over 从上一份带过来
        anchor: mt_core::audit::AnchorHealth::default(),
        anchor_verification: Some(anchor_verification),
        external: None,
        reconcile: None,
    })
}

/// 校验锚点自身的哈希与前后连接，并核对最新锚点记录的链头。
async fn verify_anchors(pool: &PgPool, full: bool) -> Result<AnchorVerification, AppError> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    // 兼容 0031 时间格式多一个 Z 的旧锚点。
    let broken: Vec<i64> = sqlx::query_scalar(
        r#"SELECT a.seq FROM mt_meta.audit_anchor a
        WHERE ($1 OR a.seq = (SELECT max(seq) FROM mt_meta.audit_anchor))
          AND (a.prev_hash IS DISTINCT FROM coalesce(
                 (SELECT p.hash FROM mt_meta.audit_anchor p WHERE p.seq < a.seq ORDER BY p.seq DESC LIMIT 1),
                 decode('00', 'hex'))
            OR (a.hash IS DISTINCT FROM mt_meta.audit_anchor_hash(a.prev_hash, a.heads, a.archives, a.created_at)
              AND a.hash IS DISTINCT FROM sha256(convert_to(
                  encode(a.prev_hash, 'hex') || '|' || a.heads::text || '|' ||
                  to_char(a.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"Z') ||
                  CASE WHEN a.archives = '[]'::jsonb THEN '' ELSE '|' || a.archives::text END, 'UTF8'))))
        ORDER BY a.seq LIMIT $2"#,
    )
    .bind(full)
    .bind(BROKEN_LIMIT as i64)
    .fetch_all(&mut *tx).await.map_err(db_error)?;
    let heads: Option<Value> =
        sqlx::query_scalar("SELECT heads FROM mt_meta.audit_anchor ORDER BY seq DESC LIMIT 1")
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
    let mut head_mismatches = Vec::new();
    if let Some(heads) = heads {
        for chain in Chain::ALL {
            let entry = &heads[chain.name()];
            let seq = entry["seq"].as_i64().filter(|s| *s >= 0);
            let expected = entry["head"].as_str();
            let actual = match seq {
                Some(0) => Some("00".to_owned()),
                Some(seq) => {
                    let hash: Option<Vec<u8>> = sqlx::query_scalar(
                        "SELECT hash FROM mt_meta.audit_chain WHERE chain = $1 AND seq = $2",
                    )
                    .bind(chain.name())
                    .bind(seq)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db_error)?;
                    hash.map(|h| hex(&h))
                }
                None => None,
            };
            if expected.is_none() || actual.as_deref() != expected {
                head_mismatches.push(chain.name().to_owned());
            }
        }
    }
    tx.commit().await.map_err(db_error)?;
    Ok(AnchorVerification {
        ok: broken.is_empty() && head_mismatches.is_empty(),
        broken,
        head_mismatches,
    })
}

/// 一个锚点（方案 "5）：所有链头打包成一行写出去之后的记录。哈希在这个类型里已经是 hex。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Anchor {
    pub seq: i64,
    pub heads: serde_json::Value,
    pub prev_hash: String,
    pub hash: String,
    pub created_at: DateTime<Utc>,
    /// 已经发布到了哪里（P2：objectlock / dingtalk 各一条）
    pub published: serde_json::Value,
    /// 锚点带上的归档清单（迁移 0031）：[{ id, chain, day, objectKey, sha256, rows, bytes, seqFrom, seqTo, createdAt }]
    pub archives: serde_json::Value,
}

/// `audit_anchor` 的一行（哈希还是 bytea，出了这个函数才转 hex）。
#[derive(sqlx::FromRow)]
struct AnchorRow {
    seq: i64,
    heads: serde_json::Value,
    prev_hash: Vec<u8>,
    hash: Vec<u8>,
    created_at: DateTime<Utc>,
    published: serde_json::Value,
    archives: serde_json::Value,
}

impl Anchor {
    /// 写到数据库之外的那份（方案 §5）。
    pub fn info(&self) -> mt_core::audit::AnchorInfo {
        mt_core::audit::AnchorInfo {
            seq: self.seq,
            algo: 1,
            heads: self.heads.clone(),
            prev_hash: self.prev_hash.clone(),
            hash: self.hash.clone(),
            created_at: self.created_at,
            archives: self.archives.clone(),
        }
    }

    /// 发到某个目标的时刻（published 里那条的 at）。
    pub fn published_at(&self, sink: &str) -> Option<DateTime<Utc>> {
        self.published
            .as_array()?
            .iter()
            .find(|p| p.get("sink").and_then(Value::as_str) == Some(sink))
            .and_then(|p| p.get("at"))
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|t| t.with_timezone(&Utc))
    }
}

impl From<AnchorRow> for Anchor {
    fn from(r: AnchorRow) -> Self {
        Anchor {
            seq: r.seq,
            heads: r.heads,
            prev_hash: hex(&r.prev_hash),
            hash: hex(&r.hash),
            created_at: r.created_at,
            published: r.published,
            archives: r.archives,
        }
    }
}

const ANCHOR_COLS: &str = "seq, heads, prev_hash, hash, created_at, published, archives";

/// 锚点列表，新的在前。`before` = 上一页最小的 seq。
pub async fn anchors(
    pool: &PgPool,
    limit: i64,
    before: Option<i64>,
) -> Result<Vec<Anchor>, AppError> {
    let rows: Vec<AnchorRow> = sqlx::query_as(&format!(
        "SELECT {ANCHOR_COLS} FROM mt_meta.audit_anchor \
         WHERE ($1::bigint IS NULL OR seq < $1) ORDER BY seq DESC LIMIT $2"
    ))
    .bind(before)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(db_error)?;
    Ok(rows.into_iter().map(Anchor::from).collect())
}

/// 各链的链头，也就是锚点里的 heads（方案 §5）：{ 链名: { seq, head } }，每条链都在，没入过链的 seq 为 0、head 为 "00"。
pub async fn heads(pool: &PgPool) -> Result<Value, AppError> {
    let rows: Vec<(String, i64, Vec<u8>)> =
        sqlx::query_as("SELECT chain, seq, hash FROM mt_meta.audit_chain_head")
            .fetch_all(pool)
            .await
            .map_err(db_error)?;
    let mut heads = serde_json::Map::new();
    for chain in Chain::ALL.iter().map(|c| c.name()) {
        heads.insert(chain.to_string(), json!({ "seq": 0, "head": "00" }));
    }
    for (chain, seq, hash) in rows {
        heads.insert(chain, json!({ "seq": seq, "head": hex(&hash) }));
    }
    Ok(Value::Object(heads))
}

/// 最新一个锚点；还没打过是 None。
pub async fn latest_anchor(pool: &PgPool) -> Result<Option<Anchor>, AppError> {
    Ok(anchors(pool, 1, None).await?.pop())
}

/// 写一个锚点（链头有变化时由 worker 调）：前身 = 最新锚点的 hash，哈希在 SQL 里算（迁移 0029），
/// 所以写锚点这件事本身也不依赖应用侧的时钟一致性。
pub async fn insert_anchor(pool: &PgPool, heads: &Value) -> Result<Anchor, AppError> {
    let row: AnchorRow = sqlx::query_as(&format!(
        "SELECT {ANCHOR_COLS} FROM mt_meta.audit_anchor_insert($1)"
    ))
    .bind(heads)
    .fetch_one(pool)
    .await
    .map_err(db_error)?;
    Ok(row.into())
}

/// 标记锚点已经发布到某个目标（objectLock / dingtalk）。
pub async fn mark_published(pool: &PgPool, seq: i64, sink: &str) -> Result<(), AppError> {
    sqlx::query("SELECT mt_meta.audit_anchor_mark_published($1, $2)")
        .bind(seq)
        .bind(sink)
        .execute(pool)
        .await
        .map_err(db_error)?;
    Ok(())
}

/// 还没发布到 `sink` 的锚点，旧的在前（最多 `limit` 个）：发布失败的下轮补发。
pub async fn unpublished(pool: &PgPool, sink: &str, limit: i64) -> Result<Vec<Anchor>, AppError> {
    let rows: Vec<AnchorRow> = sqlx::query_as(&format!(
        "SELECT {ANCHOR_COLS} FROM mt_meta.audit_anchor \
         WHERE NOT published @> jsonb_build_array(jsonb_build_object('sink', $1::text)) \
         ORDER BY seq ASC LIMIT $2"
    ))
    .bind(sink)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(db_error)?;
    Ok(rows.into_iter().map(Anchor::from).collect())
}

/// 已经发布到 `sink` 的最新一个锚点（钉钉见证按「上一次发的是哪个」决定这轮发不发）。
pub async fn last_published(pool: &PgPool, sink: &str) -> Result<Option<Anchor>, AppError> {
    let row: Option<AnchorRow> = sqlx::query_as(&format!(
        "SELECT {ANCHOR_COLS} FROM mt_meta.audit_anchor \
         WHERE published @> jsonb_build_array(jsonb_build_object('sink', $1::text)) \
         ORDER BY seq DESC LIMIT 1"
    ))
    .bind(sink)
    .fetch_optional(pool)
    .await
    .map_err(db_error)?;
    Ok(row.map(Anchor::from))
}

/// 日志行要被显式删掉之前（回收站彻底删除）先入链 release：校验时算 RELEASED（灰）而不是 ROW_MISSING（红）。
pub async fn release_rows<'a, E>(ex: E, chain: &str, rows: &[Uuid]) -> Result<(), AppError>
where
    E: sqlx::Executor<'a, Database = sqlx::Postgres>,
{
    if rows.is_empty() {
        return Ok(());
    }
    sqlx::query("SELECT mt_meta.audit_chain_release_rows($1, $2::uuid[])")
        .bind(chain)
        .bind(rows)
        .execute(ex)
        .await
        .map_err(db_error)?;
    Ok(())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(s: &str) -> Vec<u8> {
    (0..s.len().saturating_sub(1))
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

// ───────────── 操作日志（方案 "6，迁移 0030） ─────────────
//
// 业务代码在**自己的事务里**调 [log]：业务回滚，日志跟着回滚；日志写不进去，业务也不成立。
// 身份和来源不走参数（几十个站点、几百个调用方），放在任务局部变量里：mt-api 的中间件
// 按请求套一层 [scope]，worker 跑任务时自己套。没有上下文（测试、后台整理）时 [log] 不写。

/// 动作词表（方案 "6.2，只增不改）。
pub mod action {
    pub const CREATE: &str = "create";
    pub const UPDATE: &str = "update";
    pub const DELETE: &str = "delete";
    pub const RESTORE: &str = "restore";
    pub const PURGE: &str = "purge";
    pub const GRANT: &str = "grant";
    pub const REVOKE: &str = "revoke";
    pub const ROLE_CHANGE: &str = "role_change";
    pub const LOGIN: &str = "login";
    pub const LOGOUT: &str = "logout";
    pub const LOGIN_FAILED: &str = "login_failed";
    pub const PASSWORD_CHANGE: &str = "password_change";
    pub const EXPORT: &str = "export";
    pub const SHARE: &str = "share";
    pub const UNSHARE: &str = "unshare";
    pub const OVERRIDE: &str = "override";
    pub const PUBLISH: &str = "publish";
    pub const UNPUBLISH: &str = "unpublish";
    pub const APPLY: &str = "apply";
}

/// 目标词表。
pub mod target {
    pub const BASE: &str = "base";
    pub const TABLE: &str = "table";
    pub const FIELD: &str = "field";
    pub const VIEW: &str = "view";
    pub const DASHBOARD: &str = "dashboard";
    pub const DASHBOARD_FILTER: &str = "dashboard_filter";
    pub const DASHBOARD_WIDGET: &str = "dashboard_widget";
    pub const AUTOMATION: &str = "automation";
    pub const WEBHOOK: &str = "webhook";
    pub const MCP_KEY: &str = "mcp_key";
    pub const PUBLIC_SHARE: &str = "public_share";
    pub const HOOK_ENDPOINT: &str = "hook_endpoint";
    pub const IMPORT_PLAN: &str = "import_plan";
    pub const MEMBER: &str = "member";
    pub const USER: &str = "user";
    pub const SETTING: &str = "setting";
    pub const LLM_CONNECTION: &str = "llm_connection";
    pub const LLM_CALL: &str = "llm_call";
}

tokio::task_local! {
    static AUDIT_CTX: AuditCtx;
}

/// 操作日志的上下文：谁、什么性质、从哪儿来。
#[derive(Debug, Clone)]
pub struct AuditCtx {
    pub actor_id: Option<Uuid>,
    /// 'user' | 'system' | 'automation' | 'public_form'
    pub actor_kind: &'static str,
    /// '{'ip','userAgent','requestId'}'，没有的键不写
    pub source: Value,
    pub request_id: Option<String>,
}

impl AuditCtx {
    /// 后台任务：没有具体的人，算系统做的。
    pub fn system() -> Self {
        Self {
            actor_id: None,
            actor_kind: "system",
            source: Value::Null,
            request_id: None,
        }
    }
}

/// 在 'ctx' 下跑 'fut'：它里面（以及它 'await' 到的任何地方）调 [log] 都算在 'ctx' 头上。
/// 不跨 'tokio::spawn'：另起的任务要自己再套一层。
pub fn scope<F: std::future::Future>(
    ctx: AuditCtx,
    fut: F,
) -> impl std::future::Future<Output = F::Output> {
    AUDIT_CTX.scope(ctx, fut)
}

/// 当前上下文（没有就 'None'）。
pub fn current() -> Option<AuditCtx> {
    AUDIT_CTX.try_with(Clone::clone).ok()
}

/// 一条操作日志。'before' / 'after' 只放变化的键；密钥类只放路径不放值（同 'app_setting_log'）。
#[derive(Debug, Clone)]
pub struct AuditEntry {
    pub base_id: Option<Uuid>,
    /// 覆盖上下文里的身份：登录成功时上下文里还没有人。
    pub actor_id: Option<Uuid>,
    pub action: &'static str,
    pub target_type: &'static str,
    pub target_id: Option<Uuid>,
    pub target_name: Option<String>,
    pub before: Value,
    pub after: Value,
    /// 目标所在的表 / 视图：写日志时顺手查出它的 Base（填 `base_id`）；目标是表或视图本身且没给名字时也取名字。
    pub scope: Option<Scope>,
}

/// 目标在哪张表 / 哪个视图里。
#[derive(Debug, Clone, Copy)]
pub enum Scope {
    Table(Uuid),
    View(Uuid),
    /// 目标是某个账号（成员、改密码）：没给名字时取账号名。
    User(Uuid),
    /// 目标在某个仪表盘里（组件、筛选器）：日志里带上仪表盘所在的 Base。
    Dashboard(Uuid),
    /// 回收站里的东西（field / view / table / base）：按种类查出所在 Base、表和名字。
    Meta(&'static str, Uuid),
}

/// 一条操作日志的起点（[AuditEntry::new] 的短写法）。
pub fn entry(action: &'static str, target_type: &'static str) -> AuditEntry {
    AuditEntry::new(action, target_type)
}

impl AuditEntry {
    pub fn new(action: &'static str, target_type: &'static str) -> Self {
        Self {
            base_id: None,
            actor_id: None,
            action,
            target_type,
            target_id: None,
            target_name: None,
            before: Value::Null,
            after: Value::Null,
            scope: None,
        }
    }

    pub fn base(mut self, base_id: Option<Uuid>) -> Self {
        self.base_id = base_id;
        self
    }

    pub fn of(mut self, id: Option<Uuid>) -> Self {
        self.target_id = id;
        self
    }

    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.target_name = Some(name.into());
        self
    }

    pub fn before(mut self, v: Value) -> Self {
        self.before = v;
        self
    }

    pub fn after(mut self, v: Value) -> Self {
        self.after = v;
        self
    }

    pub fn by(mut self, user: Uuid) -> Self {
        self.actor_id = Some(user);
        self
    }

    /// 目标在这张表里（字段、视图、仪表盘、自动化…）：日志里带上表所在的 Base。
    pub fn in_table(mut self, table_id: Uuid) -> Self {
        self.scope = Some(Scope::Table(table_id));
        self
    }

    /// 目标是这个视图（分享）：日志里带上所在的 Base 和视图名。
    pub fn in_view(mut self, view_id: Uuid) -> Self {
        self.scope = Some(Scope::View(view_id));
        self
    }

    /// 目标是某个账号（成员、改密码）：没给名字时取账号名。
    pub fn in_dashboard(mut self, dashboard_id: Uuid) -> Self {
        self.scope = Some(Scope::Dashboard(dashboard_id));
        self
    }

    /// 回收站里的一条（kind = field / view / table / base）：日志里带上它的 Base 和名字。
    pub fn in_meta(mut self, kind: &'static str, id: Uuid) -> Self {
        self.scope = Some(Scope::Meta(kind, id));
        self
    }

    pub fn of_user(mut self, user_id: Uuid) -> Self {
        self.target_id = Some(user_id);
        self.scope = Some(Scope::User(user_id));
        self
    }
}

/// 写一条操作日志。没有上下文时不写，直接 'Ok'。
pub async fn log(ex: &mut sqlx::PgConnection, mut e: AuditEntry) -> Result<(), AppError> {
    let Some(ctx) = current() else {
        return Ok(());
    };
    match e.scope {
        Some(Scope::Table(t)) => {
            let row: Option<(Option<Uuid>, String)> =
                sqlx::query_as("SELECT base_id, name FROM mt_meta.table_def WHERE id = $1")
                    .bind(t)
                    .fetch_optional(&mut *ex)
                    .await
                    .map_err(db_error)?;
            if let Some((base_id, name)) = row {
                e.base_id = e.base_id.or(base_id);
                if e.target_type == target::TABLE && e.target_name.is_none() {
                    e.target_name = Some(name);
                }
            }
        }
        Some(Scope::View(v)) => {
            let row: Option<(Option<Uuid>, String)> = sqlx::query_as(
                "SELECT t.base_id, v.name FROM mt_meta.view_def v
                 JOIN mt_meta.table_def t ON t.id = v.table_id WHERE v.id = $1",
            )
            .bind(v)
            .fetch_optional(&mut *ex)
            .await
            .map_err(db_error)?;
            if let Some((base_id, name)) = row {
                e.base_id = e.base_id.or(base_id);
                if e.target_type == target::VIEW && e.target_name.is_none() {
                    e.target_name = Some(name);
                }
            }
        }
        Some(Scope::Dashboard(d)) => {
            let base_id: Option<Option<Uuid>> =
                sqlx::query_scalar("SELECT base_id FROM mt_meta.dashboard WHERE id = $1")
                    .bind(d)
                    .fetch_optional(&mut *ex)
                    .await
                    .map_err(db_error)?;
            e.base_id = e.base_id.or(base_id.flatten());
        }
        Some(Scope::Meta(kind, i)) => {
            let sql = match kind {
                "field" => {
                    "SELECT t.base_id, f.table_id, f.name FROM mt_meta.field f JOIN mt_meta.table_def t ON t.id = f.table_id WHERE f.id = $1"
                }
                "view" => {
                    "SELECT t.base_id, v.table_id, v.name FROM mt_meta.view_def v JOIN mt_meta.table_def t ON t.id = v.table_id WHERE v.id = $1"
                }
                "table" => "SELECT base_id, id, name FROM mt_meta.table_def WHERE id = $1",
                _ => "SELECT id, NULL::uuid, name FROM mt_meta.base WHERE id = $1",
            };
            let row: Option<(Option<Uuid>, Option<Uuid>, String)> = sqlx::query_as(sql)
                .bind(i)
                .fetch_optional(&mut *ex)
                .await
                .map_err(db_error)?;
            if let Some((base_id, _, name)) = row {
                e.base_id = e.base_id.or(base_id);
                if e.target_name.is_none() {
                    e.target_name = Some(name);
                }
            }
        }
        Some(Scope::User(u)) => {
            let name: Option<String> =
                sqlx::query_scalar("SELECT name FROM mt_meta.app_user WHERE id = $1")
                    .bind(u)
                    .fetch_optional(&mut *ex)
                    .await
                    .map_err(db_error)?;
            if e.target_name.is_none() {
                e.target_name = name;
            }
        }
        None => {}
    }
    sqlx::query(
        "INSERT INTO mt_meta.audit_log \
         (id, base_id, actor_id, actor_kind, action, target_type, target_id, target_name, before, after, source, request_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(mt_core::new_id())
    .bind(e.base_id)
    .bind(e.actor_id.or(ctx.actor_id))
    .bind(ctx.actor_kind)
    .bind(e.action)
    .bind(e.target_type)
    .bind(e.target_id)
    .bind(e.target_name)
    .bind(e.before)
    .bind(e.after)
    .bind(ctx.source)
    .bind(ctx.request_id)
    .execute(&mut *ex)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// 一行要归档的日志：链上的位置 + 规范化 JSON（和 row_hash 对得上的那份）。
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ArchivedRow {
    pub seq: i64,
    pub row_id: Uuid,
    pub row_hash: Vec<u8>,
    /// PostgreSQL 的 jsonb 文本，保留计算 row_hash 时使用的原始字节。
    pub canonical: String,
}

/// 一批归档：同一条链、同一天（UTC）的几行。
pub struct ArchiveBatch {
    pub chain: &'static str,
    pub day: chrono::NaiveDate,
    pub rows: Vec<ArchivedRow>,
}

/// 归档目标回执：写到哪、正文哈希、多大。
pub struct ArchiveReceipt {
    pub object_key: String,
    pub sha256: Vec<u8>,
    pub bytes: i64,
}

/// 归档目标（方案 D8）：把一批行写到数据库之外、改不了的地方。mt-worker 用 Object Lock 桶实现。
pub trait Archiver: Send + Sync {
    fn archive(
        &self,
        batch: ArchiveBatch,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ArchiveReceipt, AppError>> + Send + '_>,
    >;
}

/// 保留期清理的公共步骤（方案 §7、D8）：
/// 有归档目标 → 先把这一批行按规范化 JSON 归档（写不进去就整批不删，错误码 AUDIT_SINK_UNAVAILABLE），
/// 再记清单、入链 release、删行——全在一个事务里，所以「删了必归档、归档了才删」。
/// 没有归档目标 → 只 release 再删（行没了算 RELEASED，不是不见了；迁移 0031 的禁删触发器也认这个 release）。
pub async fn prune_rows(
    ex: &mut sqlx::PgConnection,
    chain: Chain,
    table: &str,
    expired: &[Uuid],
    archiver: Option<&dyn Archiver>,
) -> Result<u64, AppError> {
    if expired.is_empty() {
        return Ok(0);
    }
    // 清理前核对原始行和链上的哈希，避免 release 或归档掩盖已经发生的篡改。
    let canonical = chain.canonical();
    let rows: Vec<ArchivedRow> = sqlx::query_as(&format!(
        "SELECT c.seq, c.row_id, c.row_hash, mt_meta.{canonical}(t.*)::text AS canonical \
           FROM mt_meta.audit_chain c JOIN {table} t ON t.id = c.row_id \
          WHERE c.chain = $1 AND c.kind = 'row' AND c.algo = 1 AND c.row_id = ANY($2) \
            AND c.row_hash = sha256(convert_to(mt_meta.{canonical}(t.*)::text, 'UTF8')) \
            AND c.hash = mt_meta.audit_link_hash(c.prev_hash, c.chain, c.kind, c.row_id, c.algo, c.row_hash, c.created_at) \
          ORDER BY c.seq"
    ))
    .bind(chain.name())
    .bind(expired)
    .fetch_all(&mut *ex)
    .await
    .map_err(db_error)?;
    if rows.len() != expired.len() {
        return Err(AppError::internal(
            "待清理日志缺少审计链或与链上哈希不一致，已停止清理",
        ));
    }
    if let Some(sink) = archiver {
        let day = Utc::now().date_naive();
        let receipt = sink
            .archive(ArchiveBatch {
                chain: chain.name(),
                day,
                rows: rows.clone(),
            })
            .await
            .map_err(|e| {
                AppError::new(
                    mt_core::error::ErrorCode::AuditSinkUnavailable,
                    "归档目标写不进去，这一批先不删（归档成功才删）",
                )
                .with_source(e)
            })?;
        let (seq_from, seq_to) = match (rows.first(), rows.last()) {
            (Some(f), Some(l)) => (f.seq, l.seq),
            _ => (0, 0),
        };
        sqlx::query("SELECT mt_meta.audit_archive_record($1, $2, $3, $4, $5, $6, $7, $8)")
            .bind(chain.name())
            .bind(day)
            .bind(&receipt.object_key)
            .bind(&receipt.sha256)
            .bind(rows.len() as i64)
            .bind(receipt.bytes)
            .bind(seq_from)
            .bind(seq_to)
            .execute(&mut *ex)
            .await
            .map_err(db_error)?;
    }
    release_rows(&mut *ex, chain.name(), expired).await?;
    let done = sqlx::query(&format!("DELETE FROM {table} WHERE id = ANY($1)"))
        .bind(expired)
        .execute(ex)
        .await
        .map_err(db_error)?;
    Ok(done.rows_affected())
}

/// 没有归档目标时的清理：只 release 再删（给测试和没开 Object Lock 的部署用）。
pub async fn release_then_delete(
    ex: &mut sqlx::PgConnection,
    chain: &str,
    table: &str,
    ids: &[Uuid],
) -> Result<u64, AppError> {
    let chain = Chain::ALL
        .iter()
        .find(|c| c.name() == chain)
        .copied()
        .ok_or_else(|| AppError::internal("不认识的链"))?;
    prune_rows(ex, chain, table, ids, None).await
}

/// 没有业务事务时用：自己拿一个连接写。只给「业务本身就是一次独立写入」的站点（登录、登出）用。
pub async fn log_on(pool: &crate::PgPool, e: AuditEntry) -> Result<(), AppError> {
    let mut conn = pool.acquire().await.map_err(db_error)?;
    log(&mut conn, e).await
}
/// 回收站里一条东西的 (Base, 名字)。彻底删除前先取——删完就查不到了。
pub async fn meta_of(
    ex: &mut sqlx::PgConnection,
    kind: &'static str,
    id: Uuid,
) -> Result<(Option<Uuid>, Option<String>), AppError> {
    let sql = match kind {
        "field" => {
            "SELECT t.base_id, f.name FROM mt_meta.field f JOIN mt_meta.table_def t ON t.id = f.table_id WHERE f.id = $1"
        }
        "view" => {
            "SELECT t.base_id, v.name FROM mt_meta.view_def v JOIN mt_meta.table_def t ON t.id = v.table_id WHERE v.id = $1"
        }
        "table" => "SELECT base_id, name FROM mt_meta.table_def WHERE id = $1",
        _ => "SELECT id, name FROM mt_meta.base WHERE id = $1",
    };
    let row: Option<(Option<Uuid>, String)> = sqlx::query_as(sql)
        .bind(id)
        .fetch_optional(ex)
        .await
        .map_err(db_error)?;
    Ok(row.map(|(b, n)| (b, Some(n))).unwrap_or((None, None)))
}

// ───────────── 操作日志的查询（合同 API-M10 §1.5） ─────────────

/// 列表的筛选条件；全是可选的。
#[derive(Debug, Clone, Default)]
pub struct LogFilter {
    pub base_id: Option<Uuid>,
    pub actor_id: Option<Uuid>,
    pub actor_kind: Option<String>,
    pub action: Option<String>,
    pub target_type: Option<String>,
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
}

/// 翻页游标：上一页最后一条的 (created_at, id)。倒序，所以下一页是「比它更早」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogCursor {
    pub at: DateTime<Utc>,
    pub id: Uuid,
}

/// 游标编成不透明字符串：8 字节毫秒 + 16 字节 id 的十六进制。客户端只管原样传回。
pub fn encode_cursor(c: &LogCursor) -> String {
    let ms = c.at.timestamp_millis() as u64;
    let mut bytes = ms.to_be_bytes().to_vec();
    bytes.extend_from_slice(c.id.as_bytes());
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 解不回来（长度、十六进制不对）→ None。
pub fn decode_cursor(s: &str) -> Option<LogCursor> {
    if s.len() != 48 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let bytes: Vec<u8> = (0..24)
        .map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok())
        .collect::<Option<_>>()?;
    let (ms, id) = bytes.split_at(8);
    let at = DateTime::<Utc>::from_timestamp_millis(i64::from_be_bytes(ms.try_into().ok()?))?;
    Some(LogCursor {
        at,
        id: Uuid::from_bytes(id.try_into().ok()?),
    })
}

#[derive(sqlx::FromRow)]
struct LogRow {
    id: Uuid,
    created_at: DateTime<Utc>,
    base_id: Option<Uuid>,
    base_name: Option<String>,
    actor_id: Option<Uuid>,
    actor_name: Option<String>,
    actor_kind: String,
    action: String,
    target_type: String,
    target_id: Option<Uuid>,
    target_name: Option<String>,
    before: Value,
    after: Value,
    source: Value,
    request_id: Option<String>,
}

/// 谁做的。登录失败时 id 和名字都没有。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditActor {
    pub id: Option<Uuid>,
    pub kind: String,
    pub name: Option<String>,
}

/// 一条操作日志（页面上的形状）。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditLogItem {
    pub id: Uuid,
    pub created_at: DateTime<Utc>,
    pub base_id: Option<Uuid>,
    pub base_name: Option<String>,
    pub actor: AuditActor,
    pub action: String,
    pub target_type: String,
    pub target_id: Option<Uuid>,
    pub target_name: Option<String>,
    pub before: Value,
    pub after: Value,
    pub source: Value,
    pub request_id: Option<String>,
}

impl From<LogRow> for AuditLogItem {
    fn from(r: LogRow) -> Self {
        Self {
            id: r.id,
            created_at: r.created_at,
            base_id: r.base_id,
            base_name: r.base_name,
            actor: AuditActor {
                id: r.actor_id,
                kind: r.actor_kind,
                name: r.actor_name,
            },
            action: r.action,
            target_type: r.target_type,
            target_id: r.target_id,
            target_name: r.target_name,
            before: r.before,
            after: r.after,
            source: r.source,
            request_id: r.request_id,
        }
    }
}

const LOG_SELECT: &str = "SELECT a.id, a.created_at, a.base_id, b.name AS base_name,
         a.actor_id, u.name AS actor_name, a.actor_kind, a.action, a.target_type, a.target_id, a.target_name,
         a.before, a.after, a.source, a.request_id
    FROM mt_meta.audit_log a
    LEFT JOIN mt_meta.base b ON b.id = a.base_id
    LEFT JOIN mt_meta.app_user u ON u.id = a.actor_id
    WHERE ($1::uuid IS NULL OR a.base_id = $1)
      AND ($2::uuid IS NULL OR a.actor_id = $2)
      AND ($3::text IS NULL OR a.actor_kind = $3)
      AND ($4::text IS NULL OR a.action = $4)
      AND ($5::text IS NULL OR a.target_type = $5)
      AND ($6::timestamptz IS NULL OR a.created_at >= $6)
      AND ($7::timestamptz IS NULL OR a.created_at < $7)
      AND ($8::timestamptz IS NULL OR (a.created_at, a.id) < ($8, $9::uuid))
    ORDER BY a.created_at DESC, a.id DESC
    LIMIT $10";

/// 倒序一页，多的那条用来判断还有没有下一页。
pub async fn logs(
    pool: &PgPool,
    f: &LogFilter,
    cursor: Option<&LogCursor>,
    limit: u64,
) -> Result<(Vec<AuditLogItem>, Option<LogCursor>), AppError> {
    let rows: Vec<LogRow> = sqlx::query_as(LOG_SELECT)
        .bind(f.base_id)
        .bind(f.actor_id)
        .bind(f.actor_kind.as_deref())
        .bind(f.action.as_deref())
        .bind(f.target_type.as_deref())
        .bind(f.since)
        .bind(f.until)
        .bind(cursor.map(|c| c.at))
        .bind(cursor.map(|c| c.id))
        .bind(limit as i64 + 1)
        .fetch_all(pool)
        .await
        .map_err(db_error)?;
    let more = rows.len() as u64 > limit;
    let rows: Vec<LogRow> = rows.into_iter().take(limit as usize).collect();
    let next = if more {
        rows.last().map(|r| LogCursor {
            at: r.created_at,
            id: r.id,
        })
    } else {
        None
    };
    Ok((rows.into_iter().map(AuditLogItem::from).collect(), next))
}

/// 对账（方案 §10）：记录的 version 是改过几次的累计（插入算第 1 次），保留期内建的记录，
/// 变更历史里应该正好有 version 行。对不上的记下来——不是链断了（链只保证入链的行没被动过），
/// 而是「有一次修改根本没进历史」。只在 ddl 池上跑（没有语句超时）。
pub async fn reconcile(
    pool: &PgPool,
    since: DateTime<Utc>,
    limit: i64,
) -> Result<ReconcileReport, AppError> {
    let checked_at = Utc::now();
    let gaps_sql = "SELECT r.table_id, t.name AS table_name, r.id AS record_id, r.version, count(rv.id) AS revisions \
           FROM mt_data.record r \
           JOIN mt_meta.table_def t ON t.id = r.table_id \
           LEFT JOIN mt_meta.record_revision rv ON rv.record_id = r.id \
          WHERE r.created_at >= $1 \
          GROUP BY r.table_id, t.name, r.id, r.version \
        HAVING r.version <> count(rv.id)";
    let records: i64 =
        sqlx::query_scalar("SELECT count(*) FROM mt_data.record WHERE created_at >= $1")
            .bind(since)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    let gap_total: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM ({gaps_sql}) g"))
        .bind(since)
        .fetch_one(pool)
        .await
        .map_err(db_error)?;
    let gaps: Vec<RecordGap> = sqlx::query_as(&format!(
        "SELECT * FROM ({gaps_sql}) g ORDER BY record_id LIMIT $2"
    ))
    .bind(since)
    .bind(limit.clamp(1, RECONCILE_LIMIT))
    .fetch_all(pool)
    .await
    .map_err(db_error)?
    .into_iter()
    .map(|r: (Uuid, String, Uuid, i32, i64)| RecordGap {
        table_id: r.0,
        table_name: r.1,
        record_id: r.2,
        version: r.3,
        revisions: r.4,
    })
    .collect();
    Ok(ReconcileReport {
        checked_at,
        records,
        gap_total,
        gaps,
        error: None,
    })
}
