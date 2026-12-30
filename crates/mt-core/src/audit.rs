//! 审计链的状态模型（方案 docs/审计日志与防篡改方案.md §4、§9）。
//!
//! 校验的结果是状态不是错误（方案 D10）：接口永远 200，`ok` 与断点都在 body 里。
//! mt-db 负责算、mt-worker 定期刷新、mt-api 展示；这里只放三者共享的类型，零 IO。

use std::sync::Arc;

use arc_swap::ArcSwap;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// 一个锚点在数据库之外的样子（方案 §5）：对象存储里放的就是这份 JSON，
/// 钉钉群里发的是它的文字版；核对时从外面读回来和库里比。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnchorInfo {
    pub seq: i64,
    /// 规范化算法版本（1 = sha256 + 列清单 v1）；库比程序新时核对会说不认识。
    pub algo: i32,
    /// 各链的链头：{ 链名: { seq, head } }。
    pub heads: serde_json::Value,
    /// 上一个锚点的哈希，hex；创世是 "00"。
    pub prev_hash: String,
    pub hash: String,
    pub created_at: DateTime<Utc>,
    /// 这个锚点之后、上一个锚点之前新记的归档清单（迁移 0031）；旧对象没有这个字段 → 当空清单
    #[serde(default = "empty_json_array")]
    pub archives: serde_json::Value,
}

fn empty_json_array() -> serde_json::Value {
    serde_json::Value::Array(Vec::new())
}

/// 锚点这一侧的健康状况（方案 §6）：worker 的锚点循环每轮更新，随校验结果一起给页面。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AnchorHealth {
    /// 最新锚点的 seq；一个都没有 = 0。
    pub latest_seq: i64,
    pub latest_at: Option<DateTime<Utc>>,
    /// 链头比最新锚点新（或有链却从没打过锚点）。
    pub pending: bool,
    /// 链头变了却超过 alertMinutes 没有新锚点：锚点循环没跑、或库写不进去。页面亮红条。
    pub overdue: bool,
    /// 启用中的锚点目标（objectLock / dingtalk）。
    pub sinks: Vec<String>,
    /// 还没写到所有启用目标上的锚点数（目标挂了会涨）。
    pub unpublished: i64,
    /// 最近一次写锚点 / 发布失败的原因。
    pub error: Option<String>,
}

/// 从数据库之外核对锚点的结果（合同 API-M10 §1.4）：只认状态不抛错。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalCheck {
    /// 库里最新的锚点在外面找得到、内容一致，而且外面没有库里没有的锚点。
    pub ok: bool,
    pub checked_at: DateTime<Utc>,
    /// 比对了库里最新多少个锚点。
    pub compared: i64,
    /// 外面有、哈希 / 链头与库里不一致的。
    pub mismatched: Vec<i64>,
    /// 库里有、外面没有的（当时就没写成，或者桶里的对象没了）。
    pub missing: Vec<i64>,
    /// 外面有、库里没有的：库里的锚点行被删了。
    pub extra: Vec<i64>,
    /// 核对没跑成（主锚点没启用、连不上桶、配置不对）。
    pub error: Option<String>,
}

/// 数据库内锚点链及其记录的链头校验结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnchorVerification {
    pub ok: bool,
    pub broken: Vec<i64>,
    pub head_mismatches: Vec<String>,
}

impl ExternalCheck {
    pub fn failed(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            checked_at: Utc::now(),
            compared: 0,
            mismatched: Vec::new(),
            missing: Vec::new(),
            extra: Vec::new(),
            error: Some(error.into()),
        }
    }
}

/// 断点的原因。前三个是链本身断了；后面几个是日志行与链对不上。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    /// 链行 seq 不连续：有链行被删了。
    ChainGap,
    /// 链行的 prev_hash / hash 与前后对不上：有链行被改了。
    ChainBroken,
    /// 链头（audit_chain_head）与链最后一行不一致：链头被回拨，或链尾被删。
    ChainHeadMismatch,
    /// 日志行还在，但内容算出来的哈希与入链时不同：日志行被改了。
    RowChanged,
    /// 日志行没了，又不是保留期清理、也没有 release 记录：日志行被删了。
    RowMissing,
    /// 链行用的规范化版本我们不认识（库比程序新）。
    UnknownAlgo,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::ChainGap => "CHAIN_GAP",
            Reason::ChainBroken => "CHAIN_BROKEN",
            Reason::ChainHeadMismatch => "CHAIN_HEAD_MISMATCH",
            Reason::RowChanged => "ROW_CHANGED",
            Reason::RowMissing => "ROW_MISSING",
            Reason::UnknownAlgo => "UNKNOWN_ALGO",
        }
    }

    pub fn parse(s: &str) -> Option<Reason> {
        Some(match s {
            "CHAIN_GAP" => Reason::ChainGap,
            "CHAIN_BROKEN" => Reason::ChainBroken,
            "CHAIN_HEAD_MISMATCH" => Reason::ChainHeadMismatch,
            "ROW_CHANGED" => Reason::RowChanged,
            "ROW_MISSING" => Reason::RowMissing,
            "UNKNOWN_ALGO" => Reason::UnknownAlgo,
            _ => return None,
        })
    }
}

/// 一个断点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Broken {
    pub seq: i64,
    /// 涉及的日志行；链头不一致这类没有具体行时为空。
    pub row_id: Option<Uuid>,
    pub reason: Reason,
}

/// 一条链的状态。计数是累计的（全量校验重置、增量校验累加），断点列表有上限。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChainStatus {
    /// 链名 = 日志表名。
    pub chain: String,
    /// 链头 seq。
    pub seq: i64,
    /// 链头哈希，hex。
    pub head: String,
    /// 已校验到的 seq。
    pub verified_seq: i64,
    /// verified_seq 那一行的哈希，hex；增量校验从这里接着往后对。
    pub verified_head: String,
    /// 正常的行数（入链顺序、哈希、日志行内容都对）。
    pub ok: i64,
    /// 日志行已按保留期清理的（黄）：链行还在、行没了、入链时间早于保留期。
    pub purged: i64,
    /// 日志行被显式删除的（灰）：回收站彻底删除前入链了一条 release。
    pub released: i64,
    /// 断点总数。
    pub broken_total: i64,
    /// 断点明细，最多 [BROKEN_LIMIT] 条。
    pub broken: Vec<Broken>,
    /// 日志表里有、链里没有的行数：触发器被绕过，或链行被删。
    pub unlinked: i64,
    pub last_verified_at: DateTime<Utc>,
}

impl ChainStatus {
    pub fn empty(chain: &str) -> Self {
        Self {
            chain: chain.to_string(),
            seq: 0,
            head: "00".to_string(),
            verified_seq: 0,
            verified_head: "00".to_string(),
            ok: 0,
            purged: 0,
            released: 0,
            broken_total: 0,
            broken: Vec::new(),
            unlinked: 0,
            last_verified_at: DateTime::<Utc>::MIN_UTC,
        }
    }
}

/// 断点明细最多留多少条；总数另计。
pub const BROKEN_LIMIT: usize = 200;

/// 全部链的状态。mt-worker 每隔几秒增量校验一次并整体替换；页面点「校验」也能触发。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditStatus {
    pub chains: Vec<ChainStatus>,
    /// 最近一次是全量校验（true）还是增量（false）。
    pub full: bool,
    pub checked_at: Option<DateTime<Utc>>,
    /// 所有链都没有断点、没有游离行。
    pub ok: bool,
    /// 校验本身没跑成（连不上库等）：链状态是上一次的。
    pub error: Option<String>,
    /// 锚点循环的状况（方案 §6）。
    pub anchor: AnchorHealth,
    pub anchor_verification: Option<AnchorVerification>,
    /// 对账（方案 §10、P4）：记录的 version 和变更历史行数对不对得上；没跑过是 None。
    #[serde(default)]
    pub reconcile: Option<ReconcileReport>,
    /// 最近一次从数据库之外核对锚点的结果；没核对过是 None。
    pub external: Option<ExternalCheck>,
}

impl AuditStatus {
    /// 还没校验过。
    pub fn empty() -> Self {
        Self {
            chains: Vec::new(),
            full: false,
            checked_at: None,
            ok: false,
            error: None,
            anchor: AnchorHealth::default(),
            anchor_verification: None,
            external: None,
            reconcile: None,
        }
    }

    pub fn chain(&self, name: &str) -> Option<&ChainStatus> {
        self.chains.iter().find(|c| c.chain == name)
    }

    /// 校验只管链；锚点状况和外部核对结果是另两条线写进来的，重新校验时原样带过去。
    pub fn carry_over(&mut self, prev: &AuditStatus) {
        self.anchor = prev.anchor.clone();
        self.external = prev.external.clone();
        self.reconcile = prev.reconcile.clone();
    }
}

pub type AuditHandle = Arc<ArcSwap<AuditStatus>>;

pub fn new_handle() -> AuditHandle {
    Arc::new(ArcSwap::from_pointee(AuditStatus::empty()))
}

/// 一条对不上的记录：version 说改过 N 次，历史里只有 M 行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordGap {
    pub table_id: Uuid,
    pub table_name: String,
    pub record_id: Uuid,
    pub version: i32,
    pub revisions: i64,
}

/// 对账结果（方案 §10）：只看保留期内建的记录（更早的历史已经按保留期清掉了，没法对）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileReport {
    pub checked_at: DateTime<Utc>,
    /// 看了多少条记录
    pub records: i64,
    /// 对不上的总数
    pub gap_total: i64,
    /// 最多 [RECONCILE_LIMIT] 条明细
    pub gaps: Vec<RecordGap>,
    pub error: Option<String>,
}

/// 明细最多列这么多条；总数看 `gap_total`。
pub const RECONCILE_LIMIT: i64 = 50;

impl ReconcileReport {
    pub fn failed(msg: impl Into<String>) -> Self {
        Self {
            checked_at: DateTime::<Utc>::MIN_UTC,
            records: 0,
            gap_total: 0,
            gaps: Vec::new(),
            error: Some(msg.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reason_round_trips() {
        for r in [
            Reason::ChainGap,
            Reason::ChainBroken,
            Reason::ChainHeadMismatch,
            Reason::RowChanged,
            Reason::RowMissing,
            Reason::UnknownAlgo,
        ] {
            assert_eq!(Reason::parse(r.as_str()), Some(r));
        }
        assert_eq!(Reason::parse("PURGED"), None);
        assert_eq!(
            serde_json::to_string(&Broken {
                seq: 3,
                row_id: None,
                reason: Reason::RowChanged
            })
            .unwrap(),
            r#"{"seq":3,"rowId":null,"reason":"rowChanged"}"#
        );
    }
}
