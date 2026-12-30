//! 回收站（合同 API-M5 §4）：软删的东西列出来、恢复、到期彻底删除。
//! 这里只有纯数据形状与游标；查库在 `mt_db::trash`。
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{AppError, ErrorCode};
use crate::history::ActorRef;

/// 回收站里的一类东西。Base 只在工作台回收站里出现，其余在 Base 的回收站里。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TrashKind {
    #[default]
    Base,
    Table,
    Field,
    View,
    Record,
}

impl TrashKind {
    pub const ALL: [TrashKind; 5] = [
        TrashKind::Base,
        TrashKind::Table,
        TrashKind::Field,
        TrashKind::View,
        TrashKind::Record,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            TrashKind::Base => "base",
            TrashKind::Table => "table",
            TrashKind::Field => "field",
            TrashKind::View => "view",
            TrashKind::Record => "record",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// 界面上显示的类型名称。
    pub fn label(&self) -> &'static str {
        match self {
            TrashKind::Base => "数据空间",
            TrashKind::Table => "表",
            TrashKind::Field => "字段",
            TrashKind::View => "视图",
            TrashKind::Record => "记录",
        }
    }

    /// 彻底删除时的顺序：先孩子后父亲（合同 §4.4）。
    pub fn purge_order() -> [TrashKind; 5] {
        [
            TrashKind::Record,
            TrashKind::Field,
            TrashKind::View,
            TrashKind::Table,
            TrashKind::Base,
        ]
    }
}

/// 表 / Base 在回收站里时带着孩子的数量（恢复时它们一起回来）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashChildren {
    /// 只有 Base 有。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tables: Option<i64>,
    pub records: i64,
    pub fields: i64,
    pub views: i64,
}

/// 回收站里的一行。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashItem {
    pub kind: TrashKind,
    pub id: Uuid,
    /// 记录取主字段的值（数据还在），别的取原来的名字。
    pub name: String,
    pub base_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_id: Option<Uuid>,
    #[serde(with = "crate::time::ts_ms")]
    pub deleted_at: DateTime<Utc>,
    /// 谁删的；老数据是 None → 界面显示「—」。
    pub deleted_by: Option<ActorRef>,
    #[serde(with = "crate::time::ts_ms")]
    pub expires_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<TrashChildren>,
}

/// `GET /trash` 的查询。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrashQuery {
    /// 不带 = 工作台的回收站（只有被删的 Base）。
    pub base_id: Option<Uuid>,
    pub kind: Option<TrashKind>,
    pub limit: Option<u64>,
    pub cursor: Option<String>,
}

pub const DEFAULT_TRASH_LIMIT: u64 = 50;
pub const MAX_TRASH_LIMIT: u64 = 200;

impl TrashQuery {
    pub fn validated(self) -> Result<Self, AppError> {
        if let Some(n) = self.limit
            && !(1..=MAX_TRASH_LIMIT).contains(&n)
        {
            return Err(crate::field::invalid(
                "limit",
                format!("要在 1 到 {MAX_TRASH_LIMIT} 之间"),
            ));
        }
        Ok(self)
    }

    pub fn limit(&self) -> u64 {
        self.limit.unwrap_or(DEFAULT_TRASH_LIMIT)
    }
}

/// 恢复出来的东西带着新名字（重名时叫「xxx (恢复)」）和一起回来的孩子。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoredItem {
    pub kind: TrashKind,
    pub id: Uuid,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Restored {
    pub kind: TrashKind,
    pub id: Uuid,
    pub name: String,
    pub restored: Vec<RestoredItem>,
}

/// 保留天数与每轮清理的批量。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrashLimits {
    pub retention_days: i64,
    pub prune_batch: i64,
}

pub const DEFAULT_RETENTION_DAYS: i64 = 30;
pub const DEFAULT_PRUNE_BATCH: i64 = 500;

impl Default for TrashLimits {
    fn default() -> Self {
        Self {
            retention_days: DEFAULT_RETENTION_DAYS,
            prune_batch: DEFAULT_PRUNE_BATCH,
        }
    }
}

impl TrashLimits {
    /// `MT_TRASH_RETENTION_DAYS`（默认 30）：不是正整数 → CONFIG_INVALID。
    pub fn from_env() -> Result<Self, AppError> {
        let mut limits = Self::default();
        let raw = std::env::var("MT_TRASH_RETENTION_DAYS").unwrap_or_default();
        if !raw.trim().is_empty() {
            match raw.parse::<i64>() {
                Ok(n) if n > 0 => limits.retention_days = n,
                _ => {
                    return Err(AppError::new(
                        ErrorCode::ConfigInvalid,
                        "MT_TRASH_RETENTION_DAYS 必须是正整数",
                    )
                    .with_details(
                        serde_json::json!({ "key": "MT_TRASH_RETENTION_DAYS", "value": raw }),
                    ));
                }
            }
        }
        Ok(limits)
    }
}

/// 重名时的新名字：先试「xxx (恢复)」，还不行就「xxx (恢复) 2」「xxx (恢复) 3」……
pub fn restored_name(original: &str, taken: &[String]) -> String {
    let base = format!("{original} (恢复)");
    if !taken.iter().any(|t| t == &base) {
        return base;
    }
    for n in 2.. {
        let candidate = format!("{base} {n}");
        if !taken.iter().any(|t| t == &candidate) {
            return candidate;
        }
    }
    unreachable!("for n in 2.. 总能找到一个没被占的名字")
}

/// 翻页游标：`<删的时间毫秒>:<id>`，按 (deleted_at 倒序, id 倒序) 翻。
pub fn encode_cursor(deleted_at: DateTime<Utc>, id: Uuid) -> String {
    format!("{}:{id}", deleted_at.timestamp_millis())
}

/// 解不开的游标当没有（从第一页开始）。
pub fn decode_cursor(cursor: &str) -> Option<(i64, Uuid)> {
    let (ms, id) = cursor.split_once(':')?;
    Some((ms.parse().ok()?, Uuid::parse_str(id).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_round_trip() {
        assert_eq!(TrashKind::Base.label(), "数据空间");
        for k in TrashKind::ALL {
            assert_eq!(TrashKind::parse(k.as_str()), Some(k));
            assert_eq!(
                serde_json::to_string(&k).unwrap(),
                format!("\"{}\"", k.as_str())
            );
        }
        assert_eq!(TrashKind::parse("bases"), None);
    }

    #[test]
    fn restored_names_avoid_collisions() {
        assert_eq!(restored_name("流水", &[]), "流水 (恢复)");
        assert_eq!(
            restored_name("流水", &["流水 (恢复)".to_string()]),
            "流水 (恢复) 2"
        );
        assert_eq!(
            restored_name(
                "流水",
                &["流水 (恢复)".to_string(), "流水 (恢复) 2".to_string()]
            ),
            "流水 (恢复) 3"
        );
    }

    #[test]
    fn cursor_round_trips_and_rejects_garbage() {
        let at = DateTime::parse_from_rfc3339("2026-12-11T05:00:00.123Z")
            .unwrap()
            .with_timezone(&Utc);
        let id = Uuid::new_v4();
        let c = encode_cursor(at, id);
        assert_eq!(decode_cursor(&c), Some((at.timestamp_millis(), id)));
        assert_eq!(decode_cursor("nope"), None);
        assert_eq!(decode_cursor("12:not-a-uuid"), None);
    }

    #[test]
    fn query_rejects_bad_limit() {
        let q: TrashQuery = serde_json::from_str("{\"limit\":0}").unwrap();
        assert_eq!(q.validated().unwrap_err().code, ErrorCode::ValidationFailed);
        let q: TrashQuery = serde_json::from_str("{\"limit\":200}").unwrap();
        assert_eq!(q.validated().unwrap().limit(), 200);
        let q: TrashQuery = serde_json::from_str("{}").unwrap();
        assert_eq!(q.limit(), DEFAULT_TRASH_LIMIT);
    }
}
