//! 变更历史（L2）与事件流（L3）的纯逻辑：把捕获到的整行 before / after 翻成对外的记录形状、
//! 算出字段级 diff，以及两个接口共用的输出类型（合同 docs/API-M3.md §1、§2）。
//!
//! 捕获（触发器）与落表（drain）在 mt-db::history；这里零 IO。
//!
//! diff 的三条规则（说明书 §3）：insert 只写非空字段；update 只写变化的字段；delete 写全部非空字段。
//! 系统列（创建时间 / 更新时间）每次写都会变，不进 diff。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::error::AppError;
use crate::field::FieldDef;
use crate::record::{Record, TableSchema, decode_record};

/// 一次变更的种类。软删按 delete 记。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Insert,
    Update,
    Delete,
}

impl Op {
    pub fn as_str(self) -> &'static str {
        match self {
            Op::Insert => "insert",
            Op::Update => "update",
            Op::Delete => "delete",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "insert" => Some(Op::Insert),
            "update" => Some(Op::Update),
            "delete" => Some(Op::Delete),
            _ => None,
        }
    }
}

/// 操作者的种类。自动化写入的事件不会再触发自动化（防环地基，说明书 §2.11.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    User,
    PublicForm,
    Automation,
    System,
    /// 通过 MCP 调接口的外部智能体（写操作算在 key 的创建人头上，但种类记这个）
    Mcp,
}

impl ActorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ActorKind::User => "user",
            ActorKind::PublicForm => "public_form",
            ActorKind::Automation => "automation",
            ActorKind::System => "system",
            ActorKind::Mcp => "mcp",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "user" => Some(ActorKind::User),
            "public_form" => Some(ActorKind::PublicForm),
            "automation" => Some(ActorKind::Automation),
            "system" => Some(ActorKind::System),
            "mcp" => Some(ActorKind::Mcp),
            _ => None,
        }
    }
}

/// `mt_data.record` 的一行快照：触发器用 `to_jsonb(row)` 原样记下来的整行。
/// data 仍以字段短键为键；翻成对外的 Record 时才换成字段 id。
#[derive(Debug, Clone)]
pub struct RowSnapshot {
    pub id: Uuid,
    pub table_id: Uuid,
    pub version: i32,
    pub keyed: Map<String, Value>,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_by: Option<Uuid>,
    pub updated_at: DateTime<Utc>,
    pub deleted: bool,
}

impl RowSnapshot {
    /// 从触发器写的 `to_jsonb(row)` 里读出来。缺列、格式不对 → INTERNAL_ERROR（缓冲行只可能是我们自己写的）。
    pub fn from_row(v: &Value) -> Result<Self, AppError> {
        fn bad(what: &str) -> AppError {
            AppError::internal(format!("变更缓冲行损坏：{what}"))
        }
        let obj = v.as_object().ok_or_else(|| bad("不是对象"))?;
        let id = |k: &str| {
            obj.get(k)
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| bad(k))
        };
        let ts = |k: &str| {
            obj.get(k)
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|t| t.with_timezone(&Utc))
                .ok_or_else(|| bad(k))
        };
        let user = |k: &str| {
            obj.get(k)
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
        };
        let keyed = obj
            .get("data")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        Ok(Self {
            id: id("id")?,
            table_id: id("table_id")?,
            version: obj
                .get("version")
                .and_then(Value::as_i64)
                .ok_or_else(|| bad("version"))? as i32,
            keyed,
            created_by: user("created_by"),
            created_at: ts("created_at")?,
            updated_by: user("updated_by"),
            updated_at: ts("updated_at")?,
            deleted: obj.get("deleted_at").map(|v| !v.is_null()).unwrap_or(false),
        })
    }

    /// 对外的记录形状（与记录接口同形状：data 以字段 id 为键，含全部未删除字段）。
    pub fn to_record(&self, schema: &TableSchema) -> Record {
        decode_record(
            schema,
            self.id,
            self.version,
            &self.keyed,
            self.created_at,
            self.updated_at,
            self.created_by,
            self.updated_by,
        )
    }
}

/// 一个字段从什么（before）改成什么（after）。None = 原本没有 / 现在清空了。
#[derive(Debug, Clone, PartialEq)]
pub struct FieldChange {
    pub field_id: Uuid,
    pub before: Option<Value>,
    pub after: Option<Value>,
}

/// 字段级 diff。输出顺序 = 表的字段顺序。只看数据列，系统列不计。
///
/// 软删的记录对外等于不存在：删除 = 全部字段清空（before 有值、after 为空），恢复 = 全部字段重新出现。
/// 所以「已删」的快照在这里当作不存在。
pub fn diff(
    schema: &TableSchema,
    before: Option<&RowSnapshot>,
    after: Option<&RowSnapshot>,
) -> Vec<FieldChange> {
    fn value_of(s: Option<&RowSnapshot>, f: &FieldDef) -> Option<Value> {
        s.filter(|s| !s.deleted)
            .and_then(|s| s.keyed.get(&f.key))
            .filter(|v| !v.is_null())
            .cloned()
    }
    schema
        .fields
        .iter()
        .filter(|f| !f.ty.is_system_column())
        .filter_map(|f| {
            let b = value_of(before, f);
            let a = value_of(after, f);
            match b == a {
                true => None,
                false => Some(FieldChange {
                    field_id: f.id,
                    before: b,
                    after: a,
                }),
            }
        })
        .collect()
}

// ───────────── 接口输出的形状 ─────────────

/// 操作者。id 为空 = 没有具体的人（系统操作）。name 是账号**当前**的名字，可能为空。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorRef {
    pub id: Option<Uuid>,
    pub kind: ActorKind,
    pub name: Option<String>,
}

/// 历史里变化了一个字段。name / type 是变更当时的快照。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionField {
    pub field_id: Uuid,
    pub name: String,
    #[serde(rename = "type")]
    pub field_type: String,
    pub before: Option<Value>,
    pub after: Option<Value>,
}

/// 一次变更（合同 §1.1）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Revision {
    pub id: Uuid,
    pub record_id: Uuid,
    pub op: Op,
    /// 这次变更之后的记录版本；删除 = 软删占掉的那个版本
    pub version: i32,
    pub actor: ActorRef,
    pub is_cascade: bool,
    pub bulk_id: Option<Uuid>,
    #[serde(with = "crate::time::ts_ms")]
    pub occurred_at: DateTime<Utc>,
    pub fields: Vec<RevisionField>,
}

/// 事件流里的一条（合同 §1.2）：整行 before / after。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeEvent {
    pub id: Uuid,
    pub table_id: Uuid,
    pub record_id: Uuid,
    pub op: Op,
    pub actor: ActorRef,
    pub is_cascade: bool,
    pub bulk_id: Option<Uuid>,
    pub source: Option<Value>,
    pub changed_field_ids: Vec<Uuid>,
    pub before: Option<Record>,
    pub after: Option<Record>,
    #[serde(with = "crate::time::ts_ms")]
    pub occurred_at: DateTime<Utc>,
}

/// 游标：`<微秒时间戳>.<id>`。客户端只回传、不解析；这里的拼与拆只给服务端两个接口用。
///
/// 必须是微秒：库里 timestamptz 的精度就是微秒，截成毫秒的话正序翻页会把边界那一条再吐一遍。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub at: DateTime<Utc>,
    pub id: Uuid,
}

impl Cursor {
    pub fn encode(&self) -> String {
        format!("{}.{}", self.at.timestamp_micros(), self.id)
    }

    /// 解不出来 → `CURSOR_INVALID`。
    pub fn decode(raw: &str) -> Result<Self, AppError> {
        let (micros, id) = raw.split_once('.').ok_or_else(|| cursor_invalid(raw))?;
        // 负数时间戳（1970 年以前）不可能是我们发的
        let micros: i64 = micros
            .parse()
            .ok()
            .filter(|us| *us > 0)
            .ok_or_else(|| cursor_invalid(raw))?;
        let id = Uuid::parse_str(id).map_err(|_| cursor_invalid(raw))?;
        let at =
            DateTime::<Utc>::from_timestamp_micros(micros).ok_or_else(|| cursor_invalid(raw))?;
        Ok(Self { at, id })
    }
}

fn cursor_invalid(raw: &str) -> AppError {
    AppError::new(
        crate::error::ErrorCode::CursorInvalid,
        "cursor 格式不对：请原样回传上一次响应里的 nextCursor",
    )
    .with_details(serde_json::json!({ "cursor": raw }))
}

/// 分页参数里 「limit 默认值 / 上限」的解析：非整数或超出 [1, max] → VALIDATION_FAILED。
pub fn parse_limit(raw: Option<&str>, default: u64, max: u64, name: &str) -> Result<u64, AppError> {
    match raw {
        None | Some("") => Ok(default),
        Some(s) => {
            let n = s
                .parse::<u64>()
                .ok()
                .filter(|n| (1..=max).contains(n))
                .ok_or_else(|| crate::field::invalid(name, format!("必须是 1–{max} 的整数")))?;
            Ok(n)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::{FieldOptions, FieldType, NewField};
    use serde_json::json;

    fn field(n: u8, key: &str, name: &str, ty: FieldType) -> FieldDef {
        FieldDef::validate_new(NewField {
            table_id: Uuid::nil(),
            id: Uuid::from_u128(u128::from(n)),
            name: name.to_string(),
            ty,
            options: None::<FieldOptions>,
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
                field(1, "tit", "标题", FieldType::SingleLineText),
                field(2, "amt", "金额", FieldType::Number),
                field(3, "cre", "创建时间", FieldType::CreatedAt),
                field(4, "tag", "标签", FieldType::MultiSelect),
            ],
        )
    }

    fn snap(id: u128, version: i32, keyed: Map<String, Value>, deleted: bool) -> RowSnapshot {
        RowSnapshot {
            id: Uuid::from_u128(id),
            table_id: Uuid::nil(),
            version,
            keyed,
            created_by: None,
            created_at: DateTime::<Utc>::UNIX_EPOCH,
            updated_by: None,
            updated_at: DateTime::<Utc>::UNIX_EPOCH,
            deleted,
        }
    }

    fn ids(changes: &[FieldChange]) -> Vec<u128> {
        changes.iter().map(|c| c.field_id.as_u128()).collect()
    }

    #[test]
    fn insert_lists_non_empty_update_only_changed_delete_all() {
        let s = schema();
        let a = snap(
            7,
            1,
            Map::from_iter([("tit".into(), json!("a")), ("amt".into(), json!(0))]),
            false,
        );
        // 新增：有值的字段（金额 0 也算有值），没有的不列
        let d = diff(&s, None, Some(&a));
        assert_eq!(ids(&d), [1, 2]);
        assert_eq!(d[0].before, None);
        assert_eq!(d[0].after, Some(json!("a")));

        // 修改：只列变化的；顺序按字段顺序而不是键的顺序
        let b = snap(
            7,
            2,
            Map::from_iter([
                ("tit".into(), json!("a")),
                ("amt".into(), json!(9)),
                ("tag".into(), json!(["x"])),
            ]),
            false,
        );
        let d = diff(&s, Some(&a), Some(&b));
        assert_eq!(ids(&d), [2, 4]);
        assert_eq!(
            d[0],
            FieldChange {
                field_id: Uuid::from_u128(2),
                before: Some(json!(0)),
                after: Some(json!(9))
            }
        );

        // 清空：after = None
        let c = snap(
            7,
            3,
            Map::from_iter([("amt".into(), json!(9)), ("tag".into(), json!(["x"]))]),
            false,
        );
        let d = diff(&s, Some(&b), Some(&c));
        assert_eq!(ids(&d), [1]);
        assert_eq!(d[0].after, None);

        // 删除：全部非空字段（触发器记下的 after 是软删后的那一行，数据没变，只是多了 deleted_at）
        let d = diff(&s, Some(&b), None);
        assert_eq!(ids(&d), [1, 2, 4]);
        assert!(d.iter().all(|c| c.after.is_none()));
        let gone = snap(7, 4, b.keyed.clone(), true);
        assert_eq!(diff(&s, Some(&b), Some(&gone)), d);

        // 恢复：全部字段重新出现
        let d = diff(&s, Some(&gone), Some(&b));
        assert_eq!(ids(&d), [1, 2, 4]);
        assert!(d.iter().all(|c| c.before.is_none()));
        // 改一条已删记录的残留数据：对外什么都没变
        let mut still = gone.clone();
        still.keyed.insert("gone".into(), json!(1));
        assert!(diff(&s, Some(&gone), Some(&still)).is_empty());
    }

    #[test]
    fn system_columns_stale_keys_and_null_are_ignored() {
        let s = schema();
        let keyed = |tit: &str| {
            Map::from_iter([
                ("tit".into(), json!(tit)),
                ("gone".into(), json!("已删字段的残留")),
                ("amt".into(), Value::Null),
            ])
        };
        // 只动了已删字段的残留键：没有变化
        let a = snap(1, 1, keyed("a"), false);
        let b = snap(1, 2, keyed("a"), false);
        // 两行的 created_at / updated_at 真的变了也不进 diff（这里用同一时刻，重点是 null 与残留键）
        assert!(diff(&s, Some(&a), Some(&b)).is_empty());
        // JSON null 当作空：与「没有这个键」等价
        let c = snap(1, 3, Map::from_iter([("tit".into(), json!("a"))]), false);
        assert!(diff(&s, Some(&a), Some(&c)).is_empty());
    }

    #[test]
    fn row_snapshot_roundtrips_through_json_shape() {
        let s = schema();
        let row = json!({
            "id": "01936d6d-7a11-7000-8000-000000000007",
            "table_id": "01936d6d-7a11-7000-8000-000000000009",
            "data": { "tit": "买菜", "amt": 12.5 },
            "position": 1024,
            "version": 4,
            "created_by": "01936d6d-7a11-7000-8000-000000000002",
            "created_at": "2026-12-10T13:00:00.123000+00:00",
            "updated_by": null,
            "updated_at": "2026-12-10T13:00:05.500000+00:00",
            "deleted_at": null
        });
        let snap = RowSnapshot::from_row(&row).unwrap();
        assert_eq!(snap.version, 4);
        assert!(!snap.deleted);
        assert_eq!(
            snap.created_at.timestamp_millis() % 1000,
            123,
            "毫秒部分保留"
        );
        assert_eq!(snap.updated_at.timestamp_millis() % 1000, 500);
        let rec = snap.to_record(&s);
        assert_eq!(rec.version, 4);
        assert_eq!(rec.data["00000000-0000-0000-0000-000000000001"], "买菜");
        assert_eq!(
            rec.data["00000000-0000-0000-0000-000000000002"],
            json!(12.5)
        );
        assert_eq!(
            rec.data["00000000-0000-0000-0000-000000000004"],
            Value::Null
        );
        assert_eq!(
            rec.created_by,
            Some(Uuid::parse_str("01936d6d-7a11-7000-8000-000000000002").unwrap())
        );

        // 软删后的行
        let deleted = json!({ "id": "01936d6d-7a11-7000-8000-000000000007", "table_id": "01936d6d-7a11-7000-8000-000000000009",
            "data": {}, "position": 0, "version": 5, "created_at": "2026-12-10T13:00:00+00:00",
            "updated_at": "2026-12-10T13:00:05+00:00", "deleted_at": "2026-12-10T13:00:05+00:00" });
        assert!(RowSnapshot::from_row(&deleted).unwrap().deleted);
        // 缺列 = 损坏
        assert!(RowSnapshot::from_row(&json!({ "id": "x" })).is_err());
    }

    #[test]
    fn op_kind_and_cursor_roundtrip() {
        for op in [Op::Insert, Op::Update, Op::Delete] {
            assert_eq!(Op::parse(op.as_str()), Some(op));
            assert_eq!(serde_json::to_value(op).unwrap(), op.as_str());
        }
        assert_eq!(
            serde_json::to_value(ActorKind::PublicForm).unwrap(),
            "public_form"
        );
        assert_eq!(ActorKind::parse("automation"), Some(ActorKind::Automation));
        assert!(Op::parse("upsert").is_none());

        let c = Cursor {
            at: DateTime::<Utc>::from_timestamp_micros(1_734_355_200_123_456).unwrap(),
            id: Uuid::max(),
        };
        let raw = c.encode();
        assert_eq!(raw, "1734355200123456.ffffffff-ffff-ffff-ffff-ffffffffffff");
        assert_eq!(Cursor::decode(&raw).unwrap(), c);
        for bad in [
            "",
            "abc",
            "123",
            "123.x",
            "x.y",
            "-1.ffffffff-ffff-ffff-ffff-ffffffffffff",
        ] {
            assert!(Cursor::decode(bad).is_err(), "{bad} 不该被接受");
        }
    }

    #[test]
    fn limit_defaults_and_bounds() {
        assert_eq!(parse_limit(None, 50, 200, "limit").unwrap(), 50);
        assert_eq!(parse_limit(Some(""), 50, 200, "limit").unwrap(), 50);
        assert_eq!(parse_limit(Some("1"), 50, 200, "limit").unwrap(), 1);
        assert_eq!(parse_limit(Some("200"), 50, 200, "limit").unwrap(), 200);
        for bad in ["0", "201", "-1", "1.5", "x"] {
            assert!(parse_limit(Some(bad), 50, 200, "limit").is_err(), "{bad}");
        }
    }
}
