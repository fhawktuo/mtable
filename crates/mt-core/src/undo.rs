//! C1 撤销（实施方案 12 · C1，合同 docs/API-M1.md §2.6）：登记时的字段级快照与撤销时的回填规则。
//!
//! 撤销本身是一次新写入：原历史一直保留。这里只有纯规则——差异怎么算、回填的 patch 长什么样、
//! 响应是什么形状；锁、校验、落库在 mt-db::undo。
//!
//! 合同要点：单标签页保留本人最近 [UNDO_STACK_LIMIT] 次可撤销写入、[UNDO_TTL_HOURS] 小时；
//! 重复请求返回原结果；任何一条校验不过整批 409，什么都不回填。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::{
    error::{AppError, ErrorCode},
    record::TableSchema,
};

/// 撤销时限（小时）：超过后 worker 清理，接口按 UNDO_EXPIRED 拒绝。
pub const UNDO_TTL_HOURS: i64 = 24;

/// 前端单个标签页最多压入的可撤销事务数；超出淘汰最早的（合同 C1-4）。
pub const UNDO_STACK_LIMIT: usize = 50;

/// 一次可撤销事务的种类：单条新增 / 修改 / 删除，或一次批量。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TxnKind {
    Insert,
    Update,
    Delete,
    Bulk,
}

impl TxnKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Insert => "insert",
            Self::Update => "update",
            Self::Delete => "delete",
            Self::Bulk => "bulk",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Some(match raw {
            "insert" => Self::Insert,
            "update" => Self::Update,
            "delete" => Self::Delete,
            "bulk" => Self::Bulk,
            _ => return None,
        })
    }
}

/// 一个字段在这次写入里从什么变成什么（登记时算好，撤销时据此校验字段还在、类型没变）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    /// data 里的短键。
    pub key: String,
    pub field_id: Uuid,
    /// 登记时的字段类型名；撤销时类型变了就不回填。
    pub field_type: String,
    /// 写前的值；写前没有这个键 → None（回填 = 清空）。
    pub before: Option<Value>,
    pub after: Option<Value>,
}

/// 写前 / 写后 data（短键）的差异：只列值变了、且字段还在表里的键。
/// 已删字段的残留键不参与——回填它们没有意义，normalize_write 也不会碰它们。
pub fn changes_of(
    schema: &TableSchema,
    before: Option<&Map<String, Value>>,
    after: Option<&Map<String, Value>>,
) -> Vec<Change> {
    let empty = Map::new();
    let b = before.unwrap_or(&empty);
    let a = after.unwrap_or(&empty);
    let mut keys: Vec<&String> = b.keys().chain(a.keys()).collect();
    keys.sort();
    keys.dedup();
    let mut out = Vec::new();
    for key in keys {
        let (bv, av) = (b.get(key), a.get(key));
        if bv == av {
            continue;
        }
        let Some(f) = schema.fields.iter().find(|f| &f.key == key) else {
            continue;
        };
        out.push(Change {
            key: key.clone(),
            field_id: f.id,
            field_type: f.ty.as_str().to_string(),
            before: bv.cloned(),
            after: av.cloned(),
        });
    }
    out
}

/// 回填用的 patch（字段 id 为键）：写前没有的键用 null = 清空。
pub fn patch_of(changes: &[Change]) -> Map<String, Value> {
    let mut out = Map::new();
    for c in changes {
        out.insert(
            c.field_id.to_string(),
            c.before.clone().unwrap_or(Value::Null),
        );
    }
    out
}

/// 撤销对一条记录做了什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UndoOp {
    /// 撤销新增：记录进了回收站。
    Removed,
    /// 撤销修改：字段回到旧值。
    Reverted,
    /// 撤销删除：记录从回收站恢复。
    Restored,
}

impl UndoOp {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Removed => "removed",
            Self::Reverted => "reverted",
            Self::Restored => "restored",
        }
    }
}

/// 撤销后一条记录的新状态：版本总是递增的，撤销也不例外。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UndoRecord {
    pub record_id: Uuid,
    pub table_id: Uuid,
    pub op: UndoOp,
    pub version: i32,
}

/// POST /transactions/{id}/undo 的响应。重复请求返回首次的结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UndoResult {
    pub transaction_id: Uuid,
    #[serde(with = "crate::time::ts_ms")]
    pub undone_at: DateTime<Utc>,
    pub records: Vec<UndoRecord>,
}

/// 撤销写入带上的来源：事件流据此排除自动化 / 出站 Webhook / 关注者通知（合同 C1）。
pub fn source_of(txn_id: Uuid) -> Value {
    serde_json::json!({ "undoOf": txn_id })
}

/// 事件的 source 里是不是撤销写入；是则返回被撤销的事务 id。
pub fn undo_of(source: Option<&Value>) -> Option<Uuid> {
    source?
        .get("undoOf")?
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
}

/// 整批拒绝的错误：details.reason 说明是哪一种校验没过，可选带上记录 / 字段。
pub fn conflict(
    reason: &str,
    message: impl Into<String>,
    record_id: Option<Uuid>,
    field_id: Option<Uuid>,
) -> AppError {
    let mut details = serde_json::json!({ "reason": reason });
    if let Some(r) = record_id {
        details["recordId"] = serde_json::json!(r);
    }
    if let Some(f) = field_id {
        details["fieldId"] = serde_json::json!(f);
    }
    AppError::new(ErrorCode::UndoConflict, message).with_details(details)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::{FieldDef, FieldType, NewField};

    fn field(n: u8, key: &str, ty: FieldType) -> FieldDef {
        FieldDef::validate_new(NewField {
            table_id: Uuid::nil(),
            id: Uuid::from_u128(u128::from(n)),
            name: key.to_string(),
            ty,
            options: None,
            is_required: false,
            default_value: None,
            description: None,
            position: i64::from(n),
        })
        .unwrap()
        .tap_key(key)
    }

    trait TapKey {
        fn tap_key(self, key: &str) -> Self;
    }
    impl TapKey for FieldDef {
        fn tap_key(mut self, key: &str) -> Self {
            self.key = key.to_string();
            self
        }
    }

    fn schema() -> TableSchema {
        TableSchema::new(
            Uuid::nil(),
            vec![
                field(1, "tit", FieldType::SingleLineText),
                field(2, "amt", FieldType::Number),
            ],
        )
    }

    #[test]
    fn changes_only_list_moved_keys_that_still_have_a_field() {
        let s = schema();
        let before = Map::from_iter([
            ("tit".to_string(), Value::String("旧".into())),
            ("amt".to_string(), Value::from(1)),
            ("gone".to_string(), Value::from(9)),
        ]);
        let after = Map::from_iter([
            ("tit".to_string(), Value::String("新".into())),
            ("amt".to_string(), Value::from(1)),
            ("gone".to_string(), Value::from(10)),
        ]);
        let changes = changes_of(&s, Some(&before), Some(&after));
        assert_eq!(changes.len(), 1, "值没变的、字段已删的键都不列");
        assert_eq!(changes[0].key, "tit");
        assert_eq!(changes[0].field_id, Uuid::from_u128(1));
        assert_eq!(changes[0].field_type, "singleLineText");
        assert_eq!(changes[0].before, Some(Value::String("旧".into())));
        assert_eq!(changes[0].after, Some(Value::String("新".into())));
    }

    #[test]
    fn patch_maps_keys_to_field_ids_and_missing_before_to_null() {
        let s = schema();
        let before = Map::from_iter([("amt".to_string(), Value::from(5))]);
        let after = Map::from_iter([
            ("amt".to_string(), Value::Null),
            ("tit".to_string(), Value::String("x".into())),
        ]);
        let patch = patch_of(&changes_of(&s, Some(&before), Some(&after)));
        // 金额从 5 改成空：回填 5；标题原来没有：回填 null = 清空
        assert_eq!(patch[&Uuid::from_u128(2).to_string()], Value::from(5));
        assert_eq!(patch[&Uuid::from_u128(1).to_string()], Value::Null);
        // 新增记录的撤销没有 before：整条删除，不用 patch；修改的全部键都缺失时 patch 全是 null
        let all = patch_of(&changes_of(&s, None, Some(&after)));
        assert_eq!(all.len(), 2);
        assert!(all.values().all(|v| v.is_null()));
    }

    #[test]
    fn kind_roundtrip_and_source_marker() {
        for k in [
            TxnKind::Insert,
            TxnKind::Update,
            TxnKind::Delete,
            TxnKind::Bulk,
        ] {
            assert_eq!(TxnKind::parse(k.as_str()), Some(k));
        }
        assert_eq!(TxnKind::parse("nope"), None);
        let id = Uuid::from_u128(42);
        let src = source_of(id);
        assert_eq!(undo_of(Some(&src)), Some(id));
        assert_eq!(undo_of(None), None);
        assert_eq!(undo_of(Some(&serde_json::json!({"formViewId": "x"}))), None);
    }

    #[test]
    fn result_serializes_camel_case_millis() {
        let r = UndoResult {
            transaction_id: Uuid::nil(),
            undone_at: crate::time::now_ms(),
            records: vec![UndoRecord {
                record_id: Uuid::max(),
                table_id: Uuid::nil(),
                op: UndoOp::Restored,
                version: 7,
            }],
        };
        let v = serde_json::to_value(&r).unwrap();
        assert!(v.get("transactionId").is_some() && v.get("undoneAt").is_some());
        assert_eq!(v["records"][0]["op"], "restored");
        assert_eq!(v["records"][0]["version"], 7);
    }
}
