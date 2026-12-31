//! 审计锚点（方案 docs/审计日志与防篡改方案.md "5、"6）：把所有链头打包写一行 audit_anchor，再发布到数据库之外。
//!
//!   主锚点 objectLock：每个锚点一个对象，写进开了 Object Lock 的桶（mt_storage::AnchorStore），没写成的下轮补发；
//!   副锚点 dingtalk：钉钉审计群机器人，每 witnessMinutes 把最新锚点发一遍（见证），逾期时另发告警。
//!
//! 什么时候写锚点：链头比最新锚点新，且距上个锚点已过 anchorMinutes（没变不写，所以「很久没锚点」不等于出事）。
//! 什么时候算逾期：链头变了却超过 alertMinutes 没有新锚点——worker 没跑、或库写不进去。状况写进审计句柄，页面亮红条。
//!
//! 每一轮 [anchor_round] 都是幂等的：发过的锚点在 published 里有标记，没标记的下一轮补发。

use std::{sync::Arc, time::Duration};

use base64::Engine as _;
use chrono::{DateTime, TimeDelta, Utc};
use hmac::{Hmac, KeyInit, Mac};
use mt_core::{
    audit::{AnchorHealth, AnchorInfo, AuditHandle, AuditStatus},
    error::AppError,
    settings::Settings,
};
use mt_db::{
    Pools,
    audit::{self, Anchor},
};
use sha2::Sha256;
use tokio::sync::watch;

pub const SINK_OBJECT_LOCK: &str = "objectLock";
pub const SINK_DINGTALK: &str = "dingtalk";
/// 多久看一次链头有没有变（真正的节拍是 audit.anchorMinutes，这里是反应粒度）。
pub const ANCHOR_TICK: Duration = Duration::from_secs(15);
/// 一轮最多补发多少个锚点到主锚点。
const PUBLISH_BATCH: i64 = 20;
/// 算「到期没」时留的余量：循环每 15 秒才醒一次，不留余量会多等一轮。
fn slack() -> TimeDelta {
    TimeDelta::seconds(5)
}

pub fn minutes(m: i64) -> TimeDelta {
    TimeDelta::seconds(m.max(0) * 60)
}

/// 有没有链入过行（seq > 0）。空库不需要锚点。
pub fn heads_have_rows(heads: &serde_json::Value) -> bool {
    heads.as_object().is_some_and(|m| {
        m.values()
            .any(|v| v.get("seq").and_then(|s| s.as_i64()).unwrap_or(0) > 0)
    })
}

/// 库里的锚点 → 写到外面的那份。
pub fn anchor_info(a: &Anchor) -> AnchorInfo {
    a.info()
}

/// 这一轮做了什么（测试看它；页面看的是写进句柄的 AnchorHealth）。
#[derive(Debug, Default)]
pub struct Round {
    pub health: AnchorHealth,
    /// 这一轮写了新锚点的话是它的 seq
    pub inserted: Option<i64>,
    pub published_object_lock: usize,
    pub published_dingtalk: bool,
    /// 这一轮从「没逾期」变成「逾期」，发了告警
    pub alerted: bool,
}

/// 锚点循环：每 [ANCHOR_TICK] 跑一轮 [anchor_round]。
pub async fn anchor_loop(
    pools: Arc<Pools>,
    settings: Arc<mt_core::settings::SettingsHandle>,
    audit: AuditHandle,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut overdue = false;
    loop {
        let cfg = settings.get();
        match anchor_round(&pools, &cfg, &audit, None, overdue).await {
            Ok(r) => overdue = r.health.overdue,
            Err(e) => tracing::warn!(error = %e, "锚点循环这一轮失败"),
        }
        if crate::sleep(&mut shutdown, ANCHOR_TICK).await {
            break;
        }
        if *shutdown.borrow() {
            break;
        }
    }
}

/// 一轮：该写锚点就写 → 没发出去的补发 → 到点了发见证 → 逾期就告警 → 把状况写进句柄。
///
/// 只在「上一轮没逾期、这一轮逾期」时告警一次（prev_overdue），免得每 15 秒轰炸群。
/// 任何一步失败都只记进 health.error，不中断别的步骤。
pub async fn anchor_round(
    pools: &Pools,
    cfg: &Settings,
    audit: &AuditHandle,
    http: Option<&reqwest::Client>,
    prev_overdue: bool,
) -> Result<Round, AppError> {
    anchor_round_at(pools, cfg, audit, http, prev_overdue, Utc::now()).await
}

/// [anchor_round] 的本体，时间由调用方给（测试里能把钟拨快）。
#[allow(
    clippy::too_many_arguments,
    reason = "和时间参数一一对应，调用处只有循环和测试"
)]
pub async fn anchor_round_at(
    pools: &Pools,
    cfg: &Settings,
    audit: &AuditHandle,
    http: Option<&reqwest::Client>,
    prev_overdue: bool,
    now: DateTime<Utc>,
) -> Result<Round, AppError> {
    let a = &cfg.audit;
    let mut round = Round::default();
    round.health.sinks = enabled_sinks(cfg);
    let heads = audit::heads(&pools.meta).await?;
    let mut latest = audit::latest_anchor(&pools.meta).await?;
    let rows = heads_have_rows(&heads);
    let pending = |latest: &Option<Anchor>| latest.as_ref().is_none_or(|l| l.heads != heads);

    // 1. 链头比最新锚点新，且到了节拍 → 写一个
    if rows && pending(&latest) {
        let due = latest
            .as_ref()
            .is_none_or(|l| now - l.created_at >= minutes(a.anchor_minutes) - slack());
        if due {
            match audit::insert_anchor(&pools.meta, &heads).await {
                Ok(row) => {
                    tracing::info!(seq = row.seq, hash = %row.hash, "审计锚点已写入");
                    round.inserted = Some(row.seq);
                    latest = Some(row);
                }
                Err(e) => round.health.error = Some(format!("写锚点失败：{e}")),
            }
        }
    }

    // 2. 发到数据库之外
    let client = if round.health.sinks.is_empty() {
        None
    } else {
        match http {
            Some(c) => Some(c.clone()),
            None => match crate::http_client() {
                Ok(c) => Some(c),
                Err(e) => {
                    round.health.error =
                        Some(format!("HTTP 客户端建不起来：{}", crate::describe(e)));
                    None
                }
            },
        }
    };
    if a.sinks.object_lock.enabled {
        match mt_storage::AnchorStore::from_settings(&a.sinks.object_lock) {
            Ok(store) => {
                match audit::unpublished(&pools.meta, SINK_OBJECT_LOCK, PUBLISH_BATCH).await {
                    Ok(rows) => {
                        for row in &rows {
                            let failed = match store.put(&anchor_info(row)).await {
                                // 写进去了，或者上次已写进去了（标记没落下）：都算发布到
                                Ok(_) => match audit::mark_published(
                                    &pools.meta,
                                    row.seq,
                                    SINK_OBJECT_LOCK,
                                )
                                .await
                                {
                                    Ok(()) => {
                                        round.published_object_lock += 1;
                                        None
                                    }
                                    Err(e) => Some(format!("标记发布失败：{e}")),
                                },
                                Err(e) => Some(format!("写锚点桶失败：{e}")),
                            };
                            if let Some(f) = failed {
                                round.health.error = Some(f);
                                break;
                            }
                        }
                    }
                    Err(e) => round.health.error = Some(format!("读未发布锚点失败：{e}")),
                }
            }
            Err(e) => round.health.error = Some(format!("主锚点配置不对：{e}")),
        }
    }
    if a.sinks.dingtalk.enabled
        && let Some(client) = &client
    {
        let dt = DingTalk {
            webhook: a.sinks.dingtalk.webhook.clone(),
            secret: a.sinks.dingtalk.secret.clone(),
            client: client.clone(),
        };
        // 见证：到了 witnessMinutes 就把最新锚点发一遍（上一回发的时间从库里的标记读，重启不重发）
        let last_at = match audit::last_published(&pools.meta, SINK_DINGTALK).await {
            Ok(Some(p)) => p.published_at(SINK_DINGTALK),
            Ok(None) => None,
            Err(e) => {
                round.health.error = Some(format!("读钉钉发布标记失败：{e}"));
                None
            }
        };
        let due = a.witness_minutes > 0
            && latest.is_some()
            && last_at.is_none_or(|t| now - t >= minutes(a.witness_minutes) - slack());
        if due {
            let info = anchor_info(latest.as_ref().expect("checked above"));
            match dt.send_text(&witness_text(&info)).await {
                Ok(()) => {
                    round.published_dingtalk = true;
                    if let Err(e) =
                        audit::mark_published(&pools.meta, info.seq, SINK_DINGTALK).await
                    {
                        round.health.error = Some(format!("标记钉钉发布失败：{e}"));
                    }
                }
                Err(e) => round.health.error = Some(format!("钉钉见证发送失败：{e}")),
            }
        }
    }

    // 3. 逾期：链头变了却超过 alertMinutes 没有新锚点
    round.health.pending = rows && pending(&latest);
    round.health.latest_seq = latest.as_ref().map(|l| l.seq).unwrap_or(0);
    round.health.latest_at = latest.as_ref().map(|l| l.created_at);
    round.health.overdue =
        round.health.pending && is_overdue(latest.as_ref(), now, a.alert_minutes);
    round.health.unpublished = if a.sinks.object_lock.enabled {
        audit::unpublished(&pools.meta, SINK_OBJECT_LOCK, 1_000)
            .await?
            .len() as i64
    } else {
        0
    };
    if round.health.overdue && !prev_overdue {
        round.alerted = true;
        tracing::error!(
            latest_seq = round.health.latest_seq,
            "审计锚点逾期：链头变了却没有新锚点，见系统设置 → 审计"
        );
        if a.sinks.dingtalk.enabled
            && let Some(client) = &client
        {
            let dt = DingTalk {
                webhook: a.sinks.dingtalk.webhook.clone(),
                secret: a.sinks.dingtalk.secret.clone(),
                client: client.clone(),
            };
            if let Err(e) = dt.send_text(&alert_text(a, round.health.latest_at)).await {
                tracing::warn!(error = %e, "审计逾期告警发到钉钉失败");
            }
        }
    }

    // 4. 只更新锚点状况，保留其它任务同时写入的结果。
    audit.rcu(|current| {
        let mut st = (**current).clone();
        st.anchor = round.health.clone();
        Arc::new(st)
    });
    Ok(round)
}

/// 链头变了却超过 alertMinutes 没有新锚点。
pub fn is_overdue(latest: Option<&Anchor>, now: DateTime<Utc>, alert_minutes: i64) -> bool {
    latest.is_none_or(|l| now - l.created_at > minutes(alert_minutes))
}

fn enabled_sinks(cfg: &Settings) -> Vec<String> {
    let a = &cfg.audit;
    let mut sinks = Vec::new();
    if a.sinks.object_lock.enabled {
        sinks.push(SINK_OBJECT_LOCK.to_string());
    }
    if a.sinks.dingtalk.enabled {
        sinks.push(SINK_DINGTALK.to_string());
    }
    sinks
}

// ───────────── 钉钉机器人 ─────────────

/// 钉钉群自定义机器人（安全设置选「加签」）。只发文本；返回错误文案给 health.error。
/// 把 mt-db 交来的归档批次写进锚点桶（方案 §7、D8）：一行一条 NDJSON，正文哈希回给数据库记清单。
pub struct SinkArchiver<'a>(pub &'a mt_storage::AnchorStore);

impl mt_db::audit::Archiver for SinkArchiver<'_> {
    fn archive(
        &self,
        batch: mt_db::audit::ArchiveBatch,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<mt_db::audit::ArchiveReceipt, AppError>>
                + Send
                + '_,
        >,
    > {
        Box::pin(async move {
            let lines: Vec<String> = batch.rows.iter().map(archive_line).collect();
            let receipt = self
                .0
                .archive(&mt_storage::ArchiveObject {
                    chain: batch.chain.to_string(),
                    day: batch.day,
                    lines,
                })
                .await?;
            Ok(mt_db::audit::ArchiveReceipt {
                object_key: receipt.key,
                sha256: receipt.sha256,
                bytes: receipt.bytes,
            })
        })
    }
}

/// 直接嵌入数据库规范化文本，使归档中的 row 字节可重算 rowHash。
fn archive_line(row: &mt_db::audit::ArchivedRow) -> String {
    format!(
        r#"{{"seq":{},"rowId":"{}","rowHash":"{}","row":{}}}"#,
        row.seq,
        row.row_id,
        mt_db::audit::hex(&row.row_hash),
        row.canonical
    )
}

pub struct DingTalk {
    pub webhook: String,
    pub secret: String,
    pub client: reqwest::Client,
}

impl DingTalk {
    /// 带签名参数的地址：&timestamp=毫秒&sign=base64(HMAC-SHA256(secret, timestamp + 换行 + secret)) 再 URL 编码。
    pub fn signed_url(&self, timestamp_ms: i64) -> String {
        let sep = if self.webhook.contains('?') { '&' } else { '?' };
        format!(
            "{}{sep}timestamp={timestamp_ms}&sign={}",
            self.webhook,
            sign(&self.secret, timestamp_ms)
        )
    }

    pub async fn send_text(&self, content: &str) -> Result<(), String> {
        let ts = Utc::now().timestamp_millis();
        let resp = self
            .client
            .post(self.signed_url(ts))
            .json(&serde_json::json!({ "msgtype": "text", "text": { "content": content } }))
            .send()
            .await
            .map_err(crate::describe)?;
        let status = resp.status();
        let body: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("钉钉返回不是 JSON：{}", crate::describe(e)))?;
        if body.get("errcode").and_then(|v| v.as_i64()) == Some(0) {
            Ok(())
        } else {
            Err(format!(
                "钉钉拒收（HTTP {status}）：{}",
                body.get("errmsg")
                    .and_then(|v| v.as_str())
                    .unwrap_or("未知原因")
            ))
        }
    }
}

/// 钉钉加签：HMAC-SHA256(key = secret, msg = timestamp + 换行 + secret) → base64 → URL 编码。
pub fn sign(secret: &str, timestamp_ms: i64) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC 接受任意长度的密钥");
    mac.update(format!("{timestamp_ms}\n{secret}").as_bytes());
    let b64 = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
    percent_encode(&b64)
}

/// 只保留 URL 的未保留字符（RFC 3986）；base64 里的 + / = 必须转义。
fn percent_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// 见证消息：最新锚点的 seq、时间、各链链头、锚点哈希（前 16 位）。
pub fn witness_text(a: &AnchorInfo) -> String {
    let mut s = format!(
        "【mtable 审计见证】锚点 #{} · {} UTC\n",
        a.seq,
        a.created_at.format("%Y-%m-%d %H:%M:%S")
    );
    if let Some(obj) = a.heads.as_object() {
        for (chain, v) in obj {
            let head = v.get("head").and_then(|h| h.as_str()).unwrap_or("");
            s += &format!(
                "· {} seq {} head {}\n",
                chain,
                v.get("seq").and_then(|n| n.as_i64()).unwrap_or(0),
                short(head)
            );
        }
    }
    s += &format!(
        "锚点哈希 {}\n（这条消息就是数据库之外的一份副本；核对入口：系统设置 → 审计）",
        short(&a.hash)
    );
    s
}

/// 逾期告警文案。
pub fn alert_text(
    a: &mt_core::settings::AuditSettings,
    latest_at: Option<DateTime<Utc>>,
) -> String {
    format!(
        "【mtable 审计告警】链头已经变化，但超过 {} 分钟没有写出新锚点（上一个锚点：{}）。请检查后台任务是否在跑、数据库能否写入。",
        a.alert_minutes,
        latest_at
            .map(|t| t.format("%Y-%m-%d %H:%M:%S UTC").to_string())
            .unwrap_or_else(|| "还没有".into())
    )
}

/// 校验发现断点时通知审计群，消息只包含链名和异常数量。
pub async fn notify_integrity_failure(
    cfg: &Settings,
    status: &AuditStatus,
    http: Option<&reqwest::Client>,
) -> Result<(), String> {
    let sink = &cfg.audit.sinks.dingtalk;
    if !sink.enabled || status.ok {
        return Ok(());
    }
    let client = match http {
        Some(client) => client.clone(),
        None => crate::http_client().map_err(crate::describe)?,
    };
    let mut message =
        String::from("【mtable 审计告警】审计校验发现异常，请到系统设置 → 审计查看。");
    for chain in &status.chains {
        if chain.broken_total > 0 || chain.unlinked > 0 {
            message += &format!(
                "\n· {}：{} 处断点，{} 条游离行",
                chain.chain, chain.broken_total, chain.unlinked
            );
        }
    }
    if let Some(check) = &status.anchor_verification
        && !check.ok
    {
        message += &format!(
            "\n· 锚点异常：{} 个锚点，{} 条链头不一致",
            check.broken.len(),
            check.head_mismatches.len()
        );
    }
    DingTalk {
        webhook: sink.webhook.clone(),
        secret: sink.secret.clone(),
        client,
    }
    .send_text(&message)
    .await
}

fn short(h: &str) -> &str {
    &h[..h.len().min(16)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_is_url_safe_and_deterministic() {
        let a = sign("SECabc", 1_700_000_000_000);
        assert_eq!(a, sign("SECabc", 1_700_000_000_000));
        assert_ne!(a, sign("SECabc", 1_700_000_000_001));
        assert_ne!(a, sign("SECabd", 1_700_000_000_000));
        assert!(
            a.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.%".contains(&b)),
            "{a}"
        );
        assert!(!a.is_empty());
    }

    #[test]
    fn witness_text_lists_every_chain() {
        let info = AnchorInfo {
            seq: 12,
            algo: 1,
            heads: serde_json::json!({ "record_revision": { "seq": 3, "head": "abcdef0123456789ffff" } }),
            prev_hash: "00".into(),
            hash: "1234567890abcdef0123".into(),
            created_at: DateTime::parse_from_rfc3339("2026-12-20T13:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            archives: serde_json::json!([]),
        };
        let t = witness_text(&info);
        assert!(t.contains("#12"), "{t}");
        assert!(
            t.contains("record_revision seq 3 head abcdef0123456789"),
            "{t}"
        );
        assert!(t.contains("锚点哈希 1234567890abcdef"), "{t}");
    }
}

#[cfg(test)]
mod sink_tests {

    #[test]
    fn archiver_lines_are_ndjson_with_chain_position() {
        // 归档对象的正文由 mt-storage 写；这里只验行格式，不碰桶
        let row = mt_db::audit::ArchivedRow {
            seq: 7,
            row_id: uuid::Uuid::nil(),
            row_hash: vec![0xab],
            canonical: r#"{"a": 1}"#.into(),
        };
        let line = super::archive_line(&row);
        assert_eq!(
            line,
            format!(
                "{{\"seq\":7,\"rowId\":\"{:x}\",\"rowHash\":\"ab\",\"row\":{{\"a\": 1}}}}",
                uuid::Uuid::nil()
            )
        );
    }
}
